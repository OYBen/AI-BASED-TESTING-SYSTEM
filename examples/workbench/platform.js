(() => {
  "use strict";
  const collaborationPages = [
    ["workspaces","工作概览","M3 3h18v18H3z M3 9h18 M9 9v12"],
    ["iterations","测试项目","M3 6h18v15H3z M8 3v6 M16 3v6"],
    ["task","测试任务","M5 3h14v18H5z M8 12l3 3 5-6"],
    ["project-workbench","智能体视图","M12 3l9 9-9 9-9-9z M9 12h6 M12 9v6"],
    ["evolution","持续改进","M3 18l6-6 4 3 8-10 M15 5h6v6"],
    ["assets","知识资产","M4 5h16v14H4z M8 9h8 M8 13h5"],
  ];
  const runtimePages = [
    ["operations","运行监督","M3 13h4l2-5 4 10 2-5h6"],
    ["delivery","接入交互","M3 8h17l-4-4 M21 16H4l4 4"],
  ];
  const executionNodeEntry=["execution-nodes","执行机","M4 5h16v12H4z M8 20h8 M12 17v3"];
  const conversationEntry=["conversations","会话记录","M4 5h16v12H9l-5 4z M8 9h8 M8 13h6"];
  const masterAttributionEntry=["master-attribution","Master 受理与交接","M5 4h14v16H5z M8 8h8 M8 12h8 M8 16h4"];
  const masterPlatformEntry=["master-attribution-platform","Master 全域查阅","M4 4h16v16H4z M4 9h16 M9 9v11"];
  const adminIcon="M4 7h16 M4 12h16 M4 17h16 M9 5v4 M15 10v4 M8 15v4";
  const peopleIcon="M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8 M3 21v-3a6 6 0 0 1 12 0v3 M19 7v6 M16 10h6";
  const shieldIcon="M12 3l8 4v6c0 4-4 7-8 8-4-1-8-4-8-8V7z";
  const mcpEntry=["mcp","MCP 授权","M14 10a5 5 0 1 0-4 4l-6 6h-2v-3l5-5 M15 6h.01"];
  let projectPreviewAnchor, projectPreview;
  const authorizationPlatformEntry=["runtime-authorization-platform","运行时授权",shieldIcon];
  const authorizationWorkspaceEntry=["runtime-authorization","运行时授权",shieldIcon];
  const serviceIntegrationEntry=["service-integrations","服务集成","M8 12h8 M10 7H7a5 5 0 0 0 0 10h3 M14 7h3a5 5 0 0 1 0 10h-3"];
  const pages = [...collaborationPages,...runtimePages,executionNodeEntry,conversationEntry,mcpEntry,["members","成员",peopleIcon],
    authorizationPlatformEntry,authorizationWorkspaceEntry,serviceIntegrationEntry];
  const region = $("#platform-page");
  const nav = $("#platform-nav");
  const sidebar = $("#platform-sidebar");
  const sidebarScroll = $("#sidebar-scroll");
  const mobileSidebar=matchMedia("(max-width: 767.98px)");
  const sidebarTooltip=$("#sidebar-tooltip");
  const sidebarAdmin=$("#sidebar-admin-panel");
  let sidebarMarkup="";
  let sidebarActiveGroup=null;
  let sidebarActiveHash=null;
  let sidebarAutoOpenGroup=null;
  let reloadedSidebarHash=performance.getEntriesByType("navigation")[0]?.type==="reload" ? location.hash : null;
  const sidebarGroupOpen=key=>sidebarAutoOpenGroup===key || localStorage.getItem("abts-sidebar-group-"+key)!=="closed";
  let sidebarAdminMarkup="";
  const accountMenuElement = $("#account-menu");
  const workspaceMenuElement = $("#workspace-picker");
  let workspaceMenuKey = "";
  function accountMenu() {
    accountMenuElement.hidden = !(isSignedIn() || (engineeringMode && overview));
    const name=$("#actor").textContent.trim();
    const role=accountIdentity?.superadministrator?"平台超级管理员":accountIdentity?.administrator?"平台管理员":
      accountIdentity?"普通用户":"工程身份";
    $("#account-avatar").textContent = Array.from(name || "账")[0].toUpperCase();
    $("#topbar-role").textContent=role;
    $("#topbar-role").hidden=name===role;
    $("#topbar-account-name").textContent=name;
    $("#topbar-account-role").textContent=role;
    $("#topbar-account-role").hidden=name===role;
    if (accountMenuElement.hidden) accountMenuElement.open=false;
  }
  function closeMenu(menu, restoreFocus=false) {
    menu.open=false;
    const summary=menu.querySelector("summary");
    if (menu.classList.contains("topbar-dropdown")) summary.setAttribute("aria-expanded","false");
    if (restoreFocus) summary?.focus();
  }
  document.addEventListener("click",event=>{
    const current=event.target.closest("details.dropdown");
    document.querySelectorAll("details.dropdown[open]").forEach(menu=>{
      if (menu!==current) closeMenu(menu);
    });
    const action=event.target.closest(".dropdown-item");
    if (action && current) closeMenu(current,true);
  });
  document.addEventListener("keydown",event=>{
    if (event.key!=="Escape") return;
    const menu=event.target.closest("details.dropdown[open]");
    if (menu) closeMenu(menu,true);
  });
  for (const menu of [workspaceMenuElement,accountMenuElement]) {
    const summary=menu.querySelector("summary");
    menu.addEventListener("toggle",()=>summary.setAttribute("aria-expanded",String(menu.open)));
    menu.addEventListener("focusout",event=>{
      if (menu.open && event.relatedTarget && !menu.contains(event.relatedTarget)) closeMenu(menu);
    });
    menu.addEventListener("keydown",event=>{
      const items=[...menu.querySelectorAll('.dropdown-item:not([hidden]):not(:disabled)')];
      if (!items.length) return;
      if (event.target===summary && ["ArrowDown","ArrowUp","Enter"," "].includes(event.key)) {
        event.preventDefault();
        if (menu.open && ["Enter"," "].includes(event.key)) {
          closeMenu(menu,true);
          return;
        }
        for (const sibling of [workspaceMenuElement,accountMenuElement]) if (sibling!==menu) closeMenu(sibling);
        menu.open=true;
        summary.setAttribute("aria-expanded","true");
        (event.key==="ArrowUp"?items.at(-1):items.find(item=>item.getAttribute("aria-checked")==="true") || items[0]).focus();
      } else if (menu.open && ["ArrowDown","ArrowUp","Home","End"].includes(event.key)) {
        event.preventDefault();
        const index=items.indexOf(document.activeElement);
        const target=event.key==="Home"?0:event.key==="End"?items.length-1:
          (index+(event.key==="ArrowDown"?1:-1)+items.length)%items.length;
        items[target].focus();
      }
    });
  }
  const navToggle = $("#platform-nav-toggle");
  const desktopToggle = $("#sidebar-desktop-toggle");
  let desktopExpanded=localStorage.getItem("abts-desktop-sidebar")==="expanded";
  function syncNavToggle() {
    const mobile=mobileSidebar.matches;
    const mobileOpen=nav.classList.contains("is-open");
    const label=desktopExpanded?"收起侧栏":"展开侧栏";
    sidebar.classList.toggle("sidebar-expanded",!mobile && desktopExpanded);
    navToggle.setAttribute("aria-expanded",String(mobileOpen));
    navToggle.setAttribute("aria-label",mobileOpen?"收起工作台导航":"打开工作台导航");
    desktopToggle.setAttribute("aria-expanded",String(desktopExpanded));
    desktopToggle.setAttribute("aria-label",label);
    $("#sidebar-desktop-toggle-label").textContent=label;
  }
  function focusPageTitle() {
    const title=document.querySelector("#platform-page:not([hidden]) h1, #app:not([hidden]) h1");
    if (!title) return;
    title.tabIndex=-1;
    title.dataset.sidebarFocus="true";
    title.focus();
  }
  function focusAfterSidebarNavigation() {
    if (mobileSidebar.matches && sessionStorage.getItem("abts-sidebar-focus")===location.hash) {
      sessionStorage.removeItem("abts-sidebar-focus");
      focusPageTitle();
    }
  }
  function setNavOpen(open) {
    const mobileOpen=mobileSidebar.matches && open;
    nav.classList.toggle("is-open",mobileOpen);
    for (const entry of ["#workbench-main","#account-actions","#workspace-context",".topbar-brand","#topbar-compact-path"]) $(entry).inert=mobileOpen;
    if (mobileOpen) {
      closeMenu(workspaceMenuElement);
      closeMenu(accountMenuElement);
    }
    syncNavToggle();
  }
  function setDesktopSidebar(expanded) {
    desktopExpanded=expanded;
    localStorage.setItem("abts-desktop-sidebar",expanded?"expanded":"folded");
    closeSidebarAdmin();
    sidebarLabel(null);
    syncNavToggle();
  }
  syncNavToggle();
  navToggle.addEventListener("click",()=>setNavOpen(!nav.classList.contains("is-open")));
  desktopToggle.addEventListener("click",()=>setDesktopSidebar(!desktopExpanded));
  nav.addEventListener("click",event=>{
    const group=event.target.closest("[data-nav-group-toggle]");
    if (group) {
      const key=group.dataset.navGroupToggle;
      const expanded=group.getAttribute("aria-expanded")!=="true";
      if (sidebarAutoOpenGroup===key) sidebarAutoOpenGroup=null;
      localStorage.setItem("abts-sidebar-group-"+key,expanded?"open":"closed");
      group.setAttribute("aria-expanded",String(expanded));
      document.getElementById(group.getAttribute("aria-controls")).dataset.groupOpen=String(expanded);
      return;
    }
    const link=event.target.closest("a");
    if (!link) return;
    setNavOpen(false);
    if (mobileSidebar.matches) {
      sessionStorage.setItem("abts-sidebar-focus",new URL(link.href).hash);
      if (link.href===location.href) requestAnimationFrame(focusAfterSidebarNavigation);
    }
  });
  function closeDesktopNavOnEscape(event) {
    if (event.key!=="Escape" || mobileSidebar.matches || !desktopExpanded || !sidebarAdmin.hidden) return;
    event.preventDefault();
    event.stopPropagation();
    setDesktopSidebar(false);
    desktopToggle.focus();
  }
  nav.addEventListener("keydown",closeDesktopNavOnEscape);
  desktopToggle.addEventListener("keydown",closeDesktopNavOnEscape);
  document.addEventListener("keydown",event=>{
    if (!mobileSidebar.matches || !nav.classList.contains("is-open")) return;
    if (event.key==="Escape") {
      event.preventDefault();
      event.stopPropagation();
      setNavOpen(false);
      navToggle.focus();
    } else if (event.key==="Tab") {
      const stops=[navToggle,...nav.querySelectorAll("a[href], [data-nav-group-toggle]")].filter(item=>item.getClientRects().length);
      const current=stops.indexOf(document.activeElement);
      const next=(current+(event.shiftKey?-1:1)+stops.length)%stops.length;
      event.preventDefault();
      stops[current<0?0:next]?.focus();
    }
  },true);
  function closeSidebarAdmin(restoreFocus=false) {
    sidebarAdmin.hidden=true;
    const button=$("#sidebar-admin-toggle");
    button?.setAttribute("aria-expanded","false");
    if (restoreFocus) button?.focus();
  }
  function positionSidebarAdmin() {
    const trigger=$("#sidebar-admin-toggle");
    if (!trigger || sidebarAdmin.hidden) return;
    const point=trigger.getBoundingClientRect();
    const top=Math.max(64,Math.min(point.top,innerHeight-sidebarAdmin.offsetHeight-8));
    sidebarAdmin.style.top=top+"px";
    sidebarAdmin.style.left=Math.round(sidebar.getBoundingClientRect().right+8)+"px";
  }
  function sidebarLabel(trigger) {
    sidebarTooltip.hidden=mobileSidebar.matches || desktopExpanded || !trigger || !sidebarAdmin.hidden;
    if (sidebarTooltip.hidden) return;
    const box=trigger.getBoundingClientRect();
    sidebarTooltip.textContent=trigger.dataset.navLabel;
    sidebarTooltip.style.top=Math.min(innerHeight-44,Math.max(60,box.top+5))+"px";
  }
  nav.addEventListener("pointerover",event=>sidebarLabel(event.target.closest("[data-nav-label]")));
  nav.addEventListener("pointerout",event=>{
    if (event.target.closest("[data-nav-label]")!==event.relatedTarget?.closest?.("[data-nav-label]")) {
      sidebarLabel(nav.contains(document.activeElement)?document.activeElement.closest("[data-nav-label]"):null);
    }
  });
  nav.addEventListener("focusin",event=>{
    const link=event.target.closest("[data-nav-label]");
    if (!link || mobileSidebar.matches) return;
    const box=link.getBoundingClientRect(), rail=sidebarScroll.getBoundingClientRect();
    if (box.top<rail.top) sidebarScroll.scrollTop-=rail.top-box.top;
    if (box.bottom>rail.bottom) sidebarScroll.scrollTop+=box.bottom-rail.bottom;
    sidebarLabel(link);
  });
  nav.addEventListener("focusout",event=>{if (!nav.contains(event.relatedTarget)) sidebarLabel(null);});
  sidebarScroll.addEventListener("scroll",()=>{
    if (!sidebarAdmin.hidden) positionSidebarAdmin();
    const focused=nav.contains(document.activeElement)?document.activeElement.closest("[data-nav-label]"):null;
    sidebarLabel(focused);
  },{passive:true});
  window.addEventListener("resize",positionSidebarAdmin);
  mobileSidebar.addEventListener("change",()=>{
    closeSidebarAdmin();
    setNavOpen(false);
    sidebarLabel(null);
  });
  document.addEventListener("click",event=>{
    const toggle=event.target.closest("#sidebar-admin-toggle");
    if (toggle) {
      const opening=sidebarAdmin.hidden;
      if (!opening) return closeSidebarAdmin(true);
      sidebarAdmin.hidden=false;
      sidebarLabel(null);
      toggle.setAttribute("aria-expanded","true");
      positionSidebarAdmin();
      sidebarAdmin.querySelector("a")?.focus();
    } else if (!sidebarAdmin.hidden && (!sidebarAdmin.contains(event.target) || event.target.closest("a"))) {
      closeSidebarAdmin();
    }
  });
  document.addEventListener("keydown",event=>{
    if (event.key==="Escape" && !sidebarAdmin.hidden &&
        (sidebarAdmin.contains(event.target) || event.target.id==="sidebar-admin-toggle")) {
      event.preventDefault();
      closeSidebarAdmin(true);
    }
  });
  sidebarAdmin.addEventListener("focusout",event=>{
    const next=event.relatedTarget;
    if (!sidebarAdmin.hidden && next?.id!=="sidebar-admin-toggle" && !sidebarAdmin.contains(next)) closeSidebarAdmin();
  });
  sidebarAdmin.addEventListener("keydown",event=>{
    if (event.key==="Tab" && event.shiftKey && event.target===sidebarAdmin.querySelector("a")) {
      event.preventDefault();
      closeSidebarAdmin(true);
    }
  });
  let overview = null;
  let overviewUnmapped = false;
  let overviewSearch = "";
  let taskCreatedSort = "created_desc";
  let overviewTaskCreatedSort = "";
  let tasksSubTab = "tasks";
  let pendingIntakeCases = null;
  let pendingIntakeLoading = false;
  let pendingIntakeError = "";
  let pendingIntakeWorkspace = null;
  let summary=null, summaryDay=null, summaryIssue="", dayIssue="", summaryGeneration=0, dayGeneration=0;
  let workspaceId = new URLSearchParams(location.search).get("workspace");
  let scopeCatalog = null;
  let scopeCatalogGeneration=0;
  let accessData = null;
  const scopePages = ["scope-workspaces","scope-projects","scope-access"];
  let recordView = null;
  let recordQuery = {};
  let recordProblem = "";
  let recordGeneration = 0;
  let recordResultContext = "";
  let recordDetail = null;
  let projectKey = null;
  let projectView = null;
  let assetCatalog = null;
  let catalogToken = "";
  let mcpTab = "active";
  let membershipData=null;
  let generation = 0;
  let catalogGeneration = 0;
  let directDetail = null;
  let directTab = "attempts";
  let administrationAccounts = null;
  let accountSearch = "";
  let accountSearchGeneration = 0;
  let settingsEditor = null;
  const anchorId = () => existingId($("#receipt").value);
  const badgeLabels = {
    case_completed:"已完成", execution_submitted:"执行结果已提交", audit_submitted:"审核材料已提交", audit_recorded:"审核结论已登记",
    plan_submitted:"规划结果已提交", asset_submitted:"资产结果已提交", repeat_submitted:"重测结果已提交",
    review_pending:"待审核", awaiting_acceptance:"待验收", archived:"已归档", rework_requested:"待返工",
    active:"有效", expired:"已到期", revoked:"已撤销", invalidated:"已失效", pending_connection:"待连接", confirmed:"已确认",
    preview:"预览", published:"已发布", withdrawn:"已撤回", validated:"已验证", candidate:"候选", ready:"待领取",
    maintenance:"维护项目", release:"发布项目", iteration:"迭代项目", other:"交付项目",
    same_build:"同一构建", distinct_build:"不同构建", source_build_unknown:"原构建未登记",
    schedule:"排期", delivery:"交付", manual:"人工接管", failed:"查证未送达", dingtalk:"钉钉", tapd:"TAPD",
    observation_insufficient:"观测不足",no_progress:"运行无进展",timeout:"等候回执超时",rejected:"节点拒绝",
    wrong_generation:"回执代次不匹配",late:"晚到回执",receipt:"已收到监察事件",
  };
  const label = value => value==="leader_accepted"?"已承接":Object.hasOwn(taskControlStates,value)?taskControlStates[value]:Object.hasOwn(badgeLabels, value) ? badgeLabels[value] : tr(value);
  const status = value => '<span class="badge platform-status" data-state="' + esc(value) + '">' + esc(label(value)) + '</span>';
  const listing = (headers, rows, message, scrollLabel) => rows.length ? table(headers, rows, scrollLabel) : empty(message);
  function directoryCard(kind, title, toolbar, content, footer="") {
    return '<section class="card workbench-design-table workbench-directory'+(kind==="tasks"?' workbench-task-directory':'')+
      '" data-directory="'+kind+'" aria-label="'+esc(title)+'">'+
      (toolbar?'<div class="workbench-directory-toolbar">'+toolbar+'</div>':"")+
      '<div class="workbench-directory-content">'+content+'</div>'+
      (footer?'<footer class="workbench-directory-footer">'+footer+'</footer>':"")+'</section>';
  }
  const rowLink = (id, description = "任务 #" + id) =>
    btn(description,"platform_task",id);
  const selectKey = project => JSON.stringify([project.workspace_id || null, project.id]);
  const projectPages = ["project","project-board","project-workbench"];
  const projectsFeature = page => ["project-board","project-workbench"].includes(page);
  const agentProjects = () => (overview?.projects||[]).filter(project=>project.workspace_id===workspaceId);
  const agentProjectMemory = () => "agent-project:"+JSON.stringify([accountIdentity?.principal_id,workspaceId]);
  function agentDirectTarget() {
    const search=new URLSearchParams(location.search);
    const task=existingId(search.get("task"));
    if(route()==="project-workbench"&&!search.has("project")&&task&&search.get("workspace")===workspaceId) {
      return {id:null,workspace_id:workspaceId,directTask:task,name:"工作空间直属任务"};
    }
    return null;
  }
  const agentViewTarget=()=>agentDirectTarget()||(
    new URLSearchParams(location.search).has("project")?selectedProject():null);
  const selectedProject = () => {
    if (engineeringMode) return overview?.projects.find(project=>selectKey(project)===projectKey);
    if (!projectPages.includes(route())) return null;
    const search=new URLSearchParams(location.search);
    if(route()==="project-workbench"&&!search.has("project")){
      if(agentDirectTarget()) return null;
      const candidates=agentProjects();
      let remembered;
      try {remembered=sessionStorage.getItem(agentProjectMemory());} catch {}
      return candidates.find(project=>project.id===remembered)||(candidates.length===1?candidates[0]:null);
    }
    return overview?.projects.find(project=>project.workspace_id===workspaceId &&
      project.workspace_id===search.get("workspace") && project.id===search.get("project"));
  };
  const userTabs = [["administration","用户"],["administration-admins","系统管理员"]];
  const isUserTab = page => userTabs.some(([key])=>key===page);
  const userPanelMarkup=new WeakMap();
  function channelUserTarget(hash=location.hash) {
    const match=/^#administration\/users\/([^/]+)$/.exec(hash);
    try {return match?decodeURIComponent(match[1]):null;} catch {return null;}
  }
  const channelUserLink=username=>"#administration/users/"+encodeURIComponent(username);
  const channelUserRowId=username=>"user-detail-"+encodeURIComponent(username);
  const roleHelpLink = () => {
    const value=location.hash.slice(1);
    return /^(?:space-roles|members\/roles)(?:\/|$)/.test(value)
      || (["scope-access","members-access","members-roles"].includes(value)
        && overview?.membership_authority==="members" && !canViewPlatformSettings() && !canManageSelectedMembers());
  };
  const route = () => {
    const value = location.hash.slice(1);
    if (!engineeringMode && /^master-attribution-platform(?:\/|$)/.test(value)) return "master-attribution-platform";
    if (!engineeringMode && /^master-attribution(?:\/|$)/.test(value)) return "master-attribution";
    if (!engineeringMode && channelUserTarget()) return "administration";
    if (accountIdentity?.administrator && ["administration","administration-permissions","administration-admins"].includes(value)) {
      return value==="administration-permissions" && overview?.role_authority==="roles"?"access":value;
    }
    if (!engineeringMode && value==="access/administrators" && accountIdentity?.administrator) return "administration-admins";
    if (!engineeringMode && /^access(?:\/|$)/.test(value)) return "access";
    if (!engineeringMode && /^members(?:\/|$)/.test(value)) return "members";
    if (!engineeringMode && /^space-roles(?:\/|$)/.test(value)) return "members";
    if (!engineeringMode && ["scope-access","members-access","members-roles"].includes(value)) {
      if (canViewPlatformSettings()) return "access";
      if (overview?.membership_authority==="members") return "members";
    }
    if (scopePages.includes(value)) {
      if (value!=="scope-access") return value;
      if (canManageScopes()) return overview?.role_authority==="roles" ? "access" : value;
    }
    if (value==="unmapped" && accountIdentity?.superadministrator) return value;
    if (!engineeringMode) {
      if (value==="knowledge-sources") return "assets";
      if (value==="operations/topology") return "operations";
      if (value==="project" && new URLSearchParams(location.search).get("project_tab")==="board") return "project-board";
      if (["tasks",...projectPages].includes(value)) return value;
      if (value==="task" && !new URLSearchParams(location.search).has("task")) return "tasks";
    }
    if (engineeringMode && value===conversationEntry[0]) return "workspaces";
    return pages.some(([key]) => key === value) ? value : anchorId() ? "task" : "workspaces";
  };
  const isMasterAttributionRoute=(page=route())=>[masterAttributionEntry[0],masterPlatformEntry[0]].includes(page);
  const masterPlatformRead=()=>route()===masterPlatformEntry[0];
  function catalogUrl(page, parameters={}) {
    const url=new URL(location.pathname,location.origin);
    if (workspaceId) url.searchParams.set("workspace",workspaceId);
    for (const [key,value] of Object.entries(parameters)) url.searchParams.set(key,value);
    if(!engineeringMode&&page==="project-board"){
      url.searchParams.set("project_tab","board");
      url.hash="project";
    }else url.hash=page;
    return url;
  }
  const searchFromUrl = () => (new URLSearchParams(location.search).get("q") || "").trim();
  const taskSearch = () => !engineeringMode && route()==="tasks" ? searchFromUrl() : "";
  const activeTaskCreatedSort = () => !engineeringMode && route()==="tasks" && workspaceId ? taskCreatedSort : "";
  const projectSearch = () => (new URLSearchParams(location.search).get("project_q") || "").trim();
  function projectListUrl() {
    const query=projectSearch();
    return catalogUrl("iterations",query?{project_q:query}:{});
  }
  const taskListContextKeys=["task_list_space","task_list_rows","task_list_focus"];
  const maxTaskReturnRows=500;
  function clearTaskListContext(url) {
    for (const key of taskListContextKeys) url.searchParams.delete(key);
  }
  function taskListUrl(scope=workspaceId) {
    const origin=new URL(location.href);
    const boundScope=origin.searchParams.get("task_list_space");
    const query=route()==="task" && (!boundScope || boundScope===scope) ? searchFromUrl() : "";
    const url=catalogUrl("tasks",{...(scope?{workspace:scope}:{}),...(query?{q:query}:{})});
    if (route()==="task" && scope && scope===workspaceId && boundScope===scope &&
        origin.searchParams.get("task_list_focus")===origin.searchParams.get("task")) {
      for (const key of taskListContextKeys) url.searchParams.set(key,origin.searchParams.get(key)||"");
    }
    return url;
  }
  function focusTaskSearch() {
    const query=taskSearch();
    if (query && overviewSearch===query) $("#test-task-query")?.focus();
  }
  async function restoreTaskListContext() {
    if (route()!=="tasks") return;
    const url=new URL(location.href);
    const params=url.searchParams;
    const space=params.get("task_list_space");
    const id=existingId(params.get("task_list_focus"));
    const limit=Math.min(maxTaskReturnRows,existingId(params.get("task_list_rows"))||0);
    if (!taskListContextKeys.some(key=>params.has(key))) {focusTaskSearch();return;}
    const query=taskSearch();
    const applicable=space && space===workspaceId && overview?.workspaces?.some(item=>item.id===space) && id && limit;
    if (applicable) {
      while (overview?.next_after && overview.tasks.length<limit) {
        const cursor=overview.next_after;
        await refreshOverview(cursor);
        if (location.href!==url.href || space!==workspaceId || !overview) return;
        if (overview.next_after===cursor) break;
      }
    }
    if (location.href!==url.href) return;
    clearTaskListContext(url);
    history.replaceState(history.state,"",url);
    if (query) {focusTaskSearch();return;}
    const action=applicable && region.querySelector('.workbench-task-directory [data-action="platform_task"][data-value="'+id+'"]');
    if (action) action.focus();
    else {
      if (applicable) notice("已返回任务列表，请在当前范围内搜索原任务。");
      focusPageTitle();
    }
  }
  function clearTaskSelection() {
    active=null; directDetail=null; selected=null; repeatSummary=null; ++epoch;
    $("#receipt").value="";
    render();
  }
  function clearInactiveDetail() {
    if (engineeringMode) return;
    const page=route();
    if(!knowledgeContext()) clearKnowledgeView();
    const url=new URL(location.href);
    if(page!=="assets"&&!knowledgeProjectRoute()){
      for(const key of ["ks_q","ks_category","ks_category_id","ks_mode","ks_status","ks_usage"]) url.searchParams.delete(key);
    }
    if(!["project","project-board"].includes(page)) url.searchParams.delete("project_tab");
    if(page!=="execution-nodes"){
      for(const key of ["runner_view","runner_project","runner_node","runner_id","execution_project"]) url.searchParams.delete(key);
    }
    if (page!=="task") {
      if (active) clearTaskSelection();
      if(page!=="project-workbench") url.searchParams.delete("task");
    }
    if (!projectPages.includes(page) && page!=="task") {
      projectView=null;
      projectsView=null;
      ++projectsTicket;
      url.searchParams.delete("project");
    }
    if (page!=="project-workbench") {
      for(const key of [...url.searchParams.keys()]) if(key.startsWith("observe_")) url.searchParams.delete(key);
      for(const key of ["agent","session","delegation","decision","history"]) url.searchParams.delete(key);
    }
    if (!projectsFeature(page) && page!=="task") {
      for(const key of ["board_task","board_focus","board_q","board_assignee","board_task_type","board_mine","assignee","task_type","mine"]) url.searchParams.delete(key);
    }
    if(page!=="project-workbench"&&page!=="task"){
      for(const key of ["scope_task","log_task","log_q","log_open","log_cursor","agent_log_return"]) url.searchParams.delete(key);
    }
    if(!projectsFeature(page)) abortAgentViewReads();
    if (!["iterations","task",...projectPages].includes(page)) url.searchParams.delete("project_q");
    if (!["task","tasks","project-board"].includes(page)) {
      url.searchParams.delete("q");
      clearTaskListContext(url);
    }
    if (url.href!==location.href) history.replaceState(null,"",url);
  }
  function canManageScopes() {
    return Boolean(accountIdentity?.administrator || overview?.permissions.some(g=>
      ["workspace.manage","project.manage","role.assign","role.edit"].includes(g.action)));
  }
  const canViewPlatformSettings = () => Boolean(accountIdentity?.administrator || (engineeringMode && canManageScopes()));
  const systemWorkspaceAccess = workspace => Boolean(accountIdentity?.superadministrator &&
    overview?.workspaces?.some(space=>space.id===workspace && space.status==="active"));
  const hasSelectedGrant = actions => systemWorkspaceAccess(workspaceId) || Boolean(workspaceId && overview?.permissions?.some(grant =>
    grant.workspace_id===workspaceId && actions.includes(grant.action)));
  const canManageSelectedMembers = () => hasSelectedGrant(["workspace.member.manage"]);
  const canReadSelectedMembership = () => canManageSelectedMembers() ||
    Boolean(workspaceId && workspaceAllows("workspace.read",workspaceId,null,"workspace",workspaceId));
  const canManageProjects = () => engineeringMode ? canManageScopes() :
    overview?.membership_authority==="members" ? hasSelectedGrant(["workspace.manage","project.manage"]) :
      Boolean(accountIdentity?.superadministrator || overview?.permissions?.some(grant=>
        ["workspace.manage","project.manage"].includes(grant.action)));
  const navPageAllowed = page => {
    if(page==="evolution")return accountIdentity?.superadministrator===true;
    if (page===serviceIntegrationEntry[0]) return canManageWorkspaceIntegration();
    if (engineeringMode) return true;
    if (page===authorizationPlatformEntry[0]) return canViewPlatformSettings();
    if (page===masterPlatformEntry[0]) return accountIdentity?.superadministrator===true;
    if (["access","scope-workspaces","administration","administration-admins","administration-permissions"].includes(page)) {
      return canViewPlatformSettings();
    }
    if (page==="scope-projects") return canManageProjects();
    if (page==="members") return (overview?.membership_authority!=="members" && !roleHelpLink()) || canReadSelectedMembership() ||
      Boolean(accountIdentity?.superadministrator && overview?.workspaces?.some(space=>space.id===workspaceId));
    return true;
  };
  function renderWorkspaceSwitch() {
    const workspaces=overview?.workspaces || [];
    $("#workspace-context").hidden=engineeringMode || !isSignedIn();
    workspaceMenuElement.hidden=!workspaces.length;
    const emptyState=$("#workspace-empty-state");
    emptyState.hidden=Boolean(workspaces.length);
    emptyState.textContent=overview?"当前没有可浏览的工作空间。":"读取工作空间…";
    const current=workspaces.find(item=>item.id===workspaceId);
    const spaceName=item=>item.name+(item.status==="inactive"?"（已归档）":"");
    const selectedName=current?spaceName(current):workspaces.length===1?spaceName(workspaces[0]):"";
    $("#sidebar-current").hidden=!selectedName;
    $("#sidebar-current").textContent=selectedName?"当前空间 · "+selectedName:"";
    if (workspaceMenuElement.hidden) {
      closeMenu(workspaceMenuElement);
      return;
    }
    $("#workspace-current-name").textContent=selectedName || "选择工作空间";
    $("#workspace-switch").title=selectedName || "切换工作空间";
    const key=JSON.stringify([workspaceId,workspaces]);
    if (key===workspaceMenuKey) return;
    workspaceMenuKey=key;
    $("#workspace-options").innerHTML=workspaces.map(item=>{
      const active=item.id===workspaceId || workspaces.length===1;
      return '<button type="button" class="dropdown-item topbar-space-option" role="menuitemradio" tabindex="-1" aria-checked="'+active+
        '" data-workspace="'+esc(item.id)+'"><span><strong>'+esc(spaceName(item))+'</strong>'+
        (active?'<small>当前工作空间</small>':"")+'</span>'+(active?'<span aria-hidden="true">✓</span>':"")+'</button>';
    }).join("");
  }
  function resetWorkspaceViews() {
    clearObservations();
    executionNodeState=null;
    clearProjectNodes();
    clearKnowledgeView();
    clearKnowledgeView();
    projectKey=null; projectView=null; projectsView=null; ++projectsTicket;
    abortAgentViewReads();
    scopeCatalog=null; scopeCatalogGeneration++; membershipData=null;
    recordView=null; recordDetail=null; recordQuery={}; recordProblem="";
    recordGeneration++; assetCatalog=null;
    masterAttributionContext=null;
    masterAttributionList=null;
    masterQuestions=null;
    masterQuestionTicket++;
    clearSummary();
    clearConversations();
  }
  $("#workspace-options").addEventListener("click",async event=>{
    const next=event.target.closest("[data-workspace]")?.dataset.workspace;
    if (!next || next===workspaceId || overview?.workspaces?.length===1 || !overview?.workspaces?.some(item=>item.id===next)) return;
    if(!await confirmWorkspaceIntegrationSwitch()) return;
    const page=route();
    if (dialog.open && dialog.dataset.projectWorkspace) dialog.close();
    workspaceId=next;
    resetWorkspaceViews();
    const url=new URL(location.href);
    url.searchParams.set("workspace",next);
    for(const key of [...url.searchParams.keys()]) if(key.startsWith("observe_")) url.searchParams.delete(key);
    for(const key of ["ks_q","ks_category","ks_category_id","ks_mode","ks_status","ks_usage","runner_project","runner_node","runner_id","execution_project","project_tab"]) url.searchParams.delete(key);
    url.searchParams.delete("record");
    url.searchParams.delete("record_workspace");
    for (const key of recordFilterKeys) url.searchParams.delete("filter_"+key);
    for (const key of ["return_focus","return_scroll","return_rows"]) url.searchParams.delete(key);
    for (const key of ["summary_day","summary_focus","summary_rows","summary_todo","todo_focus"]) url.searchParams.delete(key);
    clearTaskSelection();
    url.searchParams.delete("task");
    url.searchParams.delete("project");
    url.searchParams.delete("project_q");
    url.searchParams.delete("q");
    clearTaskListContext(url);
    if (page==="task") url.hash="workspaces";
    if (projectPages.includes(page)) {
      for (const key of ["agent","session","delegation","decision","history","scope_task","log_task","log_q","log_open","log_cursor",
        "agent_log_return","project_return_task","project_return_workbench","project_focus","board_task","board_q","board_assignee","board_task_type","board_mine"]) url.searchParams.delete(key);
      if(page!=="project-workbench") url.hash="iterations";
    }
    if (page==="unmapped") url.hash="workspaces";
    if (isMasterAttributionRoute(page)) url.hash=page;
    if (page==="members") {
      const role=linkedMembershipRole();
      url.hash=roleHelpLink()?"members/roles"+(role?"/"+role:""):"members";
    }
    if (page==="conversations") history.pushState(null,"",url);
    else history.replaceState(null,"",url);
    overview=null;
    display();
    try {
      await refreshOverview();
      if (isRecordRoute()) await loadRecords();
    if (executionNodeRoute()) await loadExecutionNodes();
      if (route()==="conversations") await loadConversations();
      if (scopePages.includes(route())) await loadScopeAdmin();
      if (route()==="members") await loadMembership();
      if (mobileSidebar.matches || page==="task") {
        setNavOpen(false);
        focusPageTitle();
      } else if (event.detail===0 && !workspaceMenuElement.hidden) $("#workspace-switch").focus();
    }
    catch(error) { notice(error.message); }
  });
  const taskRows = () => active && !active.workspaceTask ? [active.task,...active.children] : [];
  const currentRow = () => taskRows().length ? section() : null;
  const scopedTask = () => active?.workspaceTask;
  function renderTopbarPath(page, name) {
    const task=page==="task"?scopedTask():null;
    const project=page==="project-workbench"?agentViewTarget():projectPages.includes(page)?selectedProject():task?.project_id?
      overview?.projects.find(item=>item.workspace_id===task.workspace_id && item.id===task.project_id):null;
    const scope=task?task.workspace_id:project?.workspace_id || workspaceId;
    const workspace=overview?.workspaces?.find(item=>item.id===scope);
    const homeLink=scope?catalogUrl("workspaces",{workspace:scope}).href:"#workspaces";
    const crumb=(title,href,kind="",current=!href)=>'<li class="breadcrumb-item '+kind+'"'+(current?' aria-current="page"':'')+'>'+
      (href?'<a href="'+esc(href)+'" title="'+esc(title)+'">'+esc(title)+'</a>':
        '<span title="'+esc(title)+'">'+esc(title)+'</span>')+'</li>';
    const back=page==="task"?["测试任务",taskListUrl(scope).href]:
      projectPages.includes(page)?["测试项目",projectListUrl().href]:null;
    const platformPages=["administration","administration-admins","administration-permissions","scope-workspaces","access","unmapped"];
    let trail=page==="execution-nodes"?crumb("运行监督","#operations"):
      page==="conversations"||isMasterAttributionRoute(page)?crumb("运行监督",null,"",false):
      platformPages.includes(page)?crumb("系统管理",null,"",false):
      scope && page!=="workspaces"?crumb(workspace?.name || scope,homeLink,"topbar-crumb-space"):"";
    if (["members","scope-projects",serviceIntegrationEntry[0]].includes(page) && !engineeringMode) trail+=crumb("空间设置",null,"",false);
    if (page==="delivery" && !engineeringMode) trail+=crumb("运行监督",null,"",false);
    if (task?.project_id) {
      trail+=crumb(project?.name || task.project_id,catalogUrl("project",{workspace:scope,project:task.project_id}).href,"topbar-crumb-project");
    }
    if (task) trail+=crumb("测试任务",back[1])+crumb("#"+task.id,null,"topbar-task-id");
    else if (projectPages.includes(page) && project) {
      trail+=crumb("测试项目",back[1])+crumb(project.name || project.id,
        page==="project-workbench"?projectViewUrl(project,"project").href:null,"topbar-crumb-project");
      if(page==="project-workbench") trail+=crumb(name,null);
    }
    else trail+=crumb(name,null);
    $("#topbar-crumbs").innerHTML=trail;
    $("#topbar-compact-path").innerHTML=back?'<a href="'+esc(back[1])+'"><span aria-hidden="true">←</span> '+back[0]+'</a>'+
      (task?'<strong class="topbar-task-id">#'+esc(task.id)+'</strong>':""):'<span class="topbar-ellipsis">'+esc(name)+'</span>';
  }
  const taskScopeRoute = id => "/v1/workbench/workspace-tasks/" + id;
  const workspaceAllows = (action, workspace, project, kind, object) => systemWorkspaceAccess(workspace) || overview?.permissions.some(grant =>
    grant.action === action && grant.workspace_id === workspace && grant.project_id === (project || null) &&
    grant.object_kind === kind && [String(object),"*"].includes(grant.object_id));
  const canDirect = action => {
    const task=scopedTask();
    return task && (workspaceAllows(action,task.workspace_id,task.project_id,"task",task.id) ||
      (task.project_id && ["task.read","task.evidence.read","report_snapshot.read"].includes(action) &&
       workspaceAllows("project.read",task.workspace_id,task.project_id,"project",task.project_id)));
  };
  const canScopedControl = action => canDirect(overview?.membership_authority==="members"
    ? "workspace.control."+action : "task.control");
  const canCreateIn = () => accountIdentity?.superadministrator ?
    (overview?.workspaces||[]).filter(space=>space.status==="active"&&(!workspaceId||workspaceId===space.id)).map(space=>space.id) :
    [...new Set((overview?.permissions || []).filter(g =>
    g.project_id == null && g.action === "task.create" && g.object_kind === "workspace" &&
    (engineeringMode || !workspaceId || g.workspace_id===workspaceId) &&
    [g.workspace_id,"*"].includes(g.object_id)).map(g => g.workspace_id))];
  const projectBase = project => "/v1/workspaces/" + encodeURIComponent(project.workspace_id) +
    "/projects/" + encodeURIComponent(project.id);
  const formInput = (name,title,type="text",hint="") =>
    '<div><label class="form-label required" for="direct-' + name + '">' + esc(title) + '</label>'+
    '<input class="form-control" id="direct-' + name + '" name="' + name + '" type="' + type + '" required'+
    (hint ? ' aria-describedby="direct-'+name+'-hint"' : '')+'>'+
    (hint ? '<div class="form-hint" id="direct-'+name+'-hint">'+esc(hint)+'</div>' : '')+'</div>';
  const selectInput = (name,title,options) => '<div><label class="form-label required" for="direct-' + name + '">' +
    esc(title) + '</label><select class="form-select" id="direct-' + name + '" name="' + name + '" required>' + options.map(option =>
      '<option value="' + esc(option) + '">' + esc(option) + '</option>').join("") + '</select></div>';

  const workbenchTitle=document.title;
  function display() {
    if(checklist&&!clCurrent(checklist)) clearChecklist();
    accountMenu();
    if(projectNodesView&&!projectNodesCurrent(projectNodesView)) clearProjectNodes();
    const integrationEditor=region.querySelector("#workspace-integration-config");
    const restoreTitleFocus=document.activeElement?.dataset.sidebarFocus==="true";
    const focusedRoleTab=document.activeElement?.closest(".workbench-role-tabs a")?.getAttribute("href");
    const preserveSummaryAttempt=document.activeElement?.dataset.summaryAttempt;
    const preserveTodo=document.activeElement?.dataset.summaryTodo;
    const oldRecordForm=$("#records-filter");
    const recordDraft=oldRecordForm?.dataset.dirty==="true" && oldRecordForm.dataset.scope===recordFormContext() ?
      new FormData(oldRecordForm) : null;
    const recordFocused=recordDraft && oldRecordForm.contains(document.activeElement)?document.activeElement.name:null;
    if (!engineeringMode && !isSignedIn()) {
      syncWorkspaceIntegration(null);
      syncChannelUser(null);
      app.hidden = true;
      region.hidden = true;
      region.replaceChildren();
      return;
    }
    const page = route();
    syncChannelUser(page);
    syncRuntimeAuthorization(page);
    syncWorkspaceIntegration(page);
    if (isRecordRoute()) recordQuery=recordFiltersFromUrl(new URLSearchParams(location.search));
    renderWorkspaceSwitch();
    const pageName = (key, title)=>engineeringMode ? ({workspaces:"工作空间",task:"任务工作台",iterations:"迭代项目",delivery:"接入与交付"}[key] || title) : title;
    const found=pages.find(([key])=>key===page);
    const name=topologyView()?"执行拓扑":(["project","project-board"].includes(page) && selectedProject()?.name) || (found?pageName(...found):({"scope-workspaces":"工作空间","scope-projects":"项目管理",
      "scope-access":"成员与授权",access:"角色权限",unmapped:"待映射任务",tasks:"测试任务",project:"测试项目",
      "project-board":"项目看板","project-workbench":"智能体视图",
      administration:"用户","administration-admins":"用户","administration-permissions":"业务权限",
      "master-attribution":masterAttributionEntry[1],"master-attribution-platform":masterPlatformEntry[1]}[page] || "系统管理"));
    document.title=page==="evolution"&&navPageAllowed(page)?name+" · "+workbenchTitle:workbenchTitle;
    renderTopbarPath(page,name);
    const icon=path=>'<svg class="platform-icon" viewBox="0 0 24 24" aria-hidden="true"><rect class="platform-icon-tone" x="2" y="2" width="20" height="20" rx="5"/><path d="'+path+'"/></svg>';
    const unmapped=accountIdentity?.superadministrator ? overview?.unmapped_count || 0 : 0;
    const navLink=([key,title,path],className="") => {
      const destination=!engineeringMode && key==="task"?"tasks":key;
      const current=page===destination || (!engineeringMode &&
        ((page==="task" && key==="task") || (["project","project-board"].includes(page) && key==="iterations") ||
          (page.startsWith("administration") && key==="administration")));
      const href=!engineeringMode && ["iterations","tasks","project-workbench"].includes(destination)
        ? catalogUrl(destination).href : "#"+destination;
      const label=esc(pageName(key,title));
      return '<a class="nav-link '+className+'" aria-label="'+label+'" data-nav-label="'+label+'" href="'+esc(href)+'"'+
        (current?' aria-current="page"':'')+'>'+icon(path)+'<span class="sidebar-link-title">'+label+'</span>'+
        (key==="unmapped"?'<span class="badge bg-yellow-lt">'+esc(unmapped)+'</span>':"")+'</a>';
    };
    const businessLinks=entries=>entries.map(entry=>navLink(entry,"sidebar-business-link")).join("");
    const groupHeading=(key,title)=>'<div class="platform-group" role="heading" aria-level="2">'+
      '<button type="button" class="sidebar-group-toggle" data-nav-group-toggle="'+key+'" aria-controls="sidebar-group-'+key+'"'+
      ' aria-expanded="'+sidebarGroupOpen(key)+'">'+title+
      '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="m5 3 5 5-5 5"/></svg></button></div>';
    const groupPanel=(key,links,className="")=>'<div class="sidebar-group-links '+className+'" id="sidebar-group-'+key+'"'+
      ' data-group-open="'+sidebarGroupOpen(key)+'">'+links+'</div>';
    const platformEntries=[
      ...(canViewPlatformSettings()?[
        ["administration","用户",peopleIcon],
        ["scope-workspaces","工作空间",adminIcon],
        ["access","角色权限",shieldIcon],
        authorizationPlatformEntry,
      ]:[]),
      mcpEntry,
      ...(unmapped?[["unmapped","待映射任务","M4 4h16v16H4z M4 9h16 M9 14h6"]]:[])
    ];
    const workspaceEntries=[
      ...(workspaceId?[authorizationWorkspaceEntry]:[]),
      ...(canManageWorkspaceIntegration()?[serviceIntegrationEntry]:[]),
      ...(workspaceId && navPageAllowed("members")?[["members","成员",peopleIcon]]:[]),
      ...(canManageProjects()?[["scope-projects","项目管理","M3 6h6l2 2h10v11H3z"]]:[]),
    ];
    const containsCurrent=entries=>entries.some(([key])=>page===key || (key==="administration"&&page.startsWith("administration")));
    const runtimeEntries=[...runtimePages,
      ...(navPageAllowed("operations") && workspaceId?[executionNodeEntry]:[]),
      ...(overview?.conversation_workspaces?.length?[conversationEntry]:[]),
      ...(masterListForCurrentScope(false)?.available?[masterAttributionEntry]:[]),
      ...(accountIdentity?.superadministrator===true && masterListForCurrentScope(true)?.available?[masterPlatformEntry]:[])];
    const activeGroup=containsCurrent(runtimeEntries)?"runtime":containsCurrent(platformEntries)?"system":
      containsCurrent(workspaceEntries)?"workspace":null;
    if (activeGroup!==sidebarActiveGroup || location.hash!==sidebarActiveHash) {
      sidebarActiveGroup=activeGroup;
      sidebarActiveHash=location.hash;
      if (sidebarActiveHash!==reloadedSidebarHash) reloadedSidebarHash=null;
      sidebarAutoOpenGroup=reloadedSidebarHash===null ? activeGroup : null;
    }
    const adminLinks=platformEntries.map(entry=>navLink(entry)).join("");
    const markup=businessLinks(collaborationPages)+groupHeading("runtime","运行监督")+groupPanel("runtime",businessLinks(runtimeEntries))+
      groupHeading("system","系统管理")+
      '<button type="button" id="sidebar-admin-toggle" class="nav-link" aria-label="系统管理" data-nav-label="系统管理" '+
      'aria-controls="sidebar-admin-panel" aria-expanded="false"'+
      (platformEntries.some(([key])=>page===key)||(page.startsWith("administration")&&canViewPlatformSettings())?' data-current="true"':'')+'>'+icon(adminIcon)+
      '<span class="sidebar-admin-arrow" aria-hidden="true">›</span></button>'+
      groupPanel("system",adminLinks,"sidebar-inline-admin")+
      (workspaceEntries.length?groupHeading("workspace","空间设置")+groupPanel("workspace",businessLinks(workspaceEntries)):"");
    if (markup!==sidebarMarkup) {
      const focusedGroup=document.activeElement?.dataset.navGroupToggle;
      closeSidebarAdmin();
      sidebarLabel(null);
      nav.innerHTML=markup;
      sidebarMarkup=markup;
      if (focusedGroup) nav.querySelector('[data-nav-group-toggle="'+focusedGroup+'"]')?.focus({preventScroll:true});
    }
    if (adminLinks!==sidebarAdminMarkup) {
      $("#sidebar-admin-links").innerHTML=adminLinks;
      sidebarAdminMarkup=adminLinks;
    }
    const search = $("#task-entry");
    const mismatch=page==="task"&&projectsTaskScopeMismatch(scopedTask());
    const hasTask = page === "task" && Boolean(active) && !mismatch;
    search.hidden = !engineeringMode;
    if (search.classList.toggle("task-query-secondary",hasTask) && search.dataset.active!=="true") search.open=false;
    if (!hasTask) search.open=true;
    search.dataset.active=String(hasTask);
    app.hidden = page !== "task" || (!engineeringMode && !hasTask);
    region.dataset.workbenchView=isUserTab(page)?"administration":page;
    region.hidden = page === "task" && (engineeringMode || hasTask);
    if (region.hidden) { displayDirect(); return; }
    const body = {workspaces:engineeringMode?workspaces:workspaceSummary, iterations:engineeringMode?projectDetails:projects, project:projectDetails, tasks:taskList,
      "project-board":projectBoard,"project-workbench":projectWorkbench,evolution:evolutionPage,
      assets:engineeringMode?engineeringAssets:knowledgeSourceDirectory, members:engineeringMode?members:membershipView, mcp, operations, delivery, conversations:conversationDirectory, access:memberRoleCatalog,
      "execution-nodes":executionNodeDirectory,
      "service-integrations":workspaceIntegrationView,
      "runtime-authorization":runtimeAuthorizationView,
      "runtime-authorization-platform":runtimeAuthorizationView,
      task:()=>panel("任务详情",empty(mismatch?"当前项目或目标不可查看。":"正在读取任务，或当前账号无权查看。")+
        '<div class="cluster mt-3">'+(projectTaskBack()||conversationTaskReturn()||
          '<a class="btn btn-primary" href="'+esc(taskListUrl().href)+'">返回测试任务</a>')+'</div>'),
      unmapped:unmappedTasks,
      "administration-permissions":legacyAdministrationPermissions,
      "master-attribution":masterAttributionView,
      "master-attribution-platform":masterAttributionView,
      "scope-workspaces":()=>scopeAdminView("workspace"),"scope-projects":()=>scopeAdminView("project"),
      "scope-access":()=>scopeAdminView("access")}[page];
    const workspacePrimary = (page==="tasks" || (engineeringMode && page==="workspaces")) && overview?.direct_enabled && canCreateIn().length ?
      '<div class="cluster">'+btn("测试身份库","platform_test_identities","")+btn("新建任务","platform_direct_create","",true)+'</div>' : "";
    const adminPrimary = page==="administration" && administrationAccounts && !settingsEditor && !channelUserTarget() ?
      btn("登记人员账号","platform_account_provision","",true) : "";
    const membership=page==="members" && !engineeringMode && membershipData?.page==="members" &&
      membershipData.space===workspaceId ? membershipData.data : null;
    const memberDirectory=membership && !selectedMembership(membership);
    const memberPrimary=memberDirectory && membership.manage ? btn("添加成员","platform_membership_add","",true) : "";
    const scopePrimary=page==="scope-workspaces"||page==="scope-projects"?
      scopeCreateAction(page==="scope-workspaces"?"workspace":"project"):"";
    const improvementLink=["operations","project-workbench"].includes(page)&&navPageAllowed(page)&&navPageAllowed("evolution")?
      '<a class="btn btn-outline-secondary" href="#evolution">持续改进</a>':"";
    const primary=improvementLink||workspacePrimary||adminPrimary||memberPrimary||scopePrimary||
      (page==="evolution"&&navPageAllowed(page)?'<button type="button" class="btn btn-primary" id="evolution-launch" data-walk="new" disabled>＋ 发起走查</button>':"");
    const memberContext=memberDirectory?'<p class="minimals-page-context">'+
      esc(overview?.workspaces?.find(item=>item.id===workspaceId)?.name||workspaceId)+'</p>':"";
    const heading='<div class="page-header m-0 workbench-view-heading"><div class="row g-2 align-items-center"><div class="col"><h1 class="page-title">'+
      esc(name)+'</h1>'+memberContext+'</div>'+(primary?'<div class="col-auto">'+primary+'</div>':'')+'</div></div>';
    if(page!=="project-workbench"&&observations) clearObservations();
    if (isUserTab(page) && navPageAllowed(page)) {
      displayUserAdministration(page,heading,adminPrimary);
      if (restoreTitleFocus) focusPageTitle();
      return;
    }
    const content=navPageAllowed(page) ? body() : overview ?
      '<p class="alert alert-warning" role="status">当前账号在此范围没有访问权限。</p>' :
      '<p class="text-secondary" role="status">正在读取访问范围…</p>';
    hideProjectPreview();
    region.innerHTML = heading+content;
    syncObservations();
    syncChecklist();
    if(!engineeringMode&&!mismatch&&workspaceId&&navPageAllowed(page)&&page==="project-workbench")showDelegations(page);
    const updatedIntegrationEditor=region.querySelector("#workspace-integration-config");
    if(integrationEditor&&updatedIntegrationEditor?.dataset.scope===integrationEditor.dataset.scope&&
      updatedIntegrationEditor.dataset.credentialEditor===integrationEditor.dataset.credentialEditor)
      updatedIntegrationEditor.replaceWith(integrationEditor);
    syncProjectPreviewTabStops();
    const newRecordForm=$("#records-filter");
    if (recordDraft && newRecordForm && newRecordForm.dataset.scope===oldRecordForm.dataset.scope) {
      newRecordForm.dataset.dirty="true";
      const workspaceField=newRecordForm.elements.workspace_id;
      if (workspaceField && workspaceField.value!==recordDraft.get("workspace_id")) {
        workspaceField.value=recordDraft.get("workspace_id");
        newRecordForm.elements.project_id.innerHTML=recordProjectOptions(workspaceField.value,recordDraft.get("project_id"));
      }
      for (const [key,value] of recordDraft) {
        const input=newRecordForm.elements.namedItem(key);
        if (input && (input.tagName!=="SELECT" || [...input.options].some(option=>option.value===value))) input.value=value;
      }
      if (recordFocused) newRecordForm.elements.namedItem(recordFocused)?.focus({preventScroll:true});
    }
    if (restoreTitleFocus) focusPageTitle();
    if (page==="access" && focusedRoleTab) {
      [...region.querySelectorAll(".workbench-role-tabs a")]
        .find(tab=>tab.getAttribute("href")===focusedRoleTab)?.focus({preventScroll:true});
    }
    if (page==="workspaces"&&preserveSummaryAttempt) {
      [...region.querySelectorAll("[data-summary-attempt]")].find(link=>link.dataset.summaryAttempt===preserveSummaryAttempt)?.focus({preventScroll:true});
    }
    if (page==="workspaces" && preserveTodo) region.querySelector('[data-summary-todo="'+preserveTodo+'"]')?.focus({preventScroll:true});
    if (engineeringMode && !active && overview) {
      $("#actor").textContent = overview.actor;
      $("#disconnect").hidden = false;
      accountMenu();
    }
  }

  function clearContext() {
    clearObservations();
    executionNodeState=null;
    executionNodeDrafts.clear();
    clearKnowledgeView();
    clearKnowledgeView();
    masterAttributionContext=null;
    masterAttributionList=null;
    masterPlatformList=null;
    masterQuestions=null;
    masterQuestionTicket++;
    masterAttributionKeys.clear();
    generation++;
    catalogGeneration++;
    overview = null;
    overviewUnmapped = false;
    overviewSearch = "";
    projectKey = null;
    projectView = null;
    projectsView=null;
    ++projectsTicket;
    abortAgentViewReads();
    assetCatalog = null;
    directDetail = null;
    administrationAccounts = null;
    accountSearch = "";
    accountSearchGeneration++;
    scopeCatalog=null; scopeCatalogGeneration++; recordView=null; recordDetail=null; recordQuery={}; recordProblem=""; recordGeneration++;
    accessData=null;
    membershipData=null;
    settingsEditor = null;
    catalogToken = "";
    clearSummary();
    clearConversations();
  }

  const masterAttributionStates={
    pending:"已收件，待归属",proposed:"待确认归属",needs_clarification:"需补充或重新确认",
    confirmed:"归属已确认",numbered:"已有任务编号",ready:"规划工作已就绪"
  };
  const masterDispatchStates={
    waiting_confirmation:"等待归属确认",waiting_handoff:"等待交接清单",ready:"可派发规划",stale:"交接依据已变化"
  };
  const masterClaimStates={
    queued:"待 Runner 领取",leased:"Runner 已领取",loaded:"Runner 已装载",
    accepted:"Leader 已承接",reconciliation_required:"需核对旧租约"
  };
  const masterSchedulerStates={waiting_runner:"等待合格 Runner",group_open:"当前候选组开放领取"};
  const masterSchedulerReasons={
    awaiting_scheduler:"等待协调端选组",group_opened:"已开放当前候选组",
    window_expired:"上一领取窗口已到期",group_no_longer_eligible:"原候选组已不符合条件",
    no_eligible_runner:"当前没有合格 Runner",all_groups_exhausted:"本轮候选组已用尽",exit_reconciled:"旧代次退出已核对"
  };
  let masterAttributionContext=null;
  let masterAttributionList=null;
  let masterPlatformList=null;
  const masterAttributionKeys=new Map();
  const masterHash=(platform=masterPlatformRead())=>"#"+(platform?masterPlatformEntry[0]:masterAttributionEntry[0]);
  const masterItemLink=(key,ordinal,platform)=>masterHash(platform)+"/"+encodeURIComponent(key)+"/"+ordinal;
  const masterItemId=(key,ordinal)=>"master-list-"+key+"-"+ordinal;
  function masterListForCurrentScope(platform=masterPlatformRead()) {
    const state=platform?masterPlatformList:masterAttributionList;
    return state?.space===(platform?null:workspaceId) && state?.actor===accountIdentity?.principal_id ? state : null;
  }
  function readMasterListResponse(result) {
    const validKey=value=>typeof value==="string" && /^[0-9a-f]{64}$/.test(value);
    const validOrdinal=value=>Number.isSafeInteger(value) && value>0;
    if (!Array.isArray(result?.items) || result.items.length>50 || result.items.some(row=>
      !row || !validKey(row.intake_key) || !validOrdinal(row.ordinal) || typeof row.objective!=="string" ||
      !row.attribution || typeof row.attribution!=="object")) throw new Error("Invalid Master list response");
    const last=result.items.at(-1);
    if (result.next!==null && (!validKey(result.next?.after_key) || !validOrdinal(result.next?.after_ordinal) ||
        last?.intake_key!==result.next.after_key || last?.ordinal!==result.next.after_ordinal)) {
      throw new Error("Invalid Master list cursor");
    }
    return result;
  }
  async function loadMasterAttributionList({more=false,refresh=false,platform=masterPlatformRead()}={}) {
    if (engineeringMode || !isSignedIn() || !accountIdentity?.principal_id ||
        (platform?accountIdentity.superadministrator!==true:!workspaceId)) return;
    const prior=masterListForCurrentScope(platform);
    if (prior?.busy || (prior && !more && !refresh)) return;
    if (more && !prior?.next) return;
    const state=prior??{actor:accountIdentity.principal_id,space:platform?null:workspaceId,items:[],next:null,available:false};
    if (platform) masterPlatformList=state;
    else masterAttributionList=state;
    const wasAvailable=state.available;
    state.busy=true;
    state.error=null;
    if (isMasterAttributionRoute() && masterPlatformRead()===platform && !masterAttributionTarget()) {
      for (const button of region.querySelectorAll('[data-action="platform_master_attribution_more"],[data-action="platform_master_attribution_list"]')) {
        submitState(button,true);
      }
    }
    const query=new URLSearchParams(platform?{view_scope:"platform"}:{workspace_id:state.space});
    if (more) {
      query.set("after_key",state.next.after_key);
      query.set("after_ordinal",String(state.next.after_ordinal));
    }
    let firstNew;
    try {
      const result=readMasterListResponse(await request("/v1/workbench/master-attributions?"+query));
      const known=new Set(more?state.items.map(row=>masterItemId(row.intake_key,row.ordinal)):[]);
      const additions=result.items.filter(row=>{
        const id=masterItemId(row.intake_key,row.ordinal);
        if (known.has(id)) return false;
        known.add(id);
        return true;
      });
      if (more && result.next && result.next.after_key===state.next.after_key &&
          result.next.after_ordinal===state.next.after_ordinal) throw new Error("Master cursor did not advance");
      state.items=more?[...state.items,...additions]:additions;
      state.next=result.next;
      state.available=true;
      firstNew=more?additions[0]:null;
    } catch(error) {
      if ([401,403,404].includes(error.status)) {
        state.items=[];
        state.next=null;
        state.available=false;
        state.error=platform?"当前账号无法打开 Master 全域查阅，或当前版本尚未提供此入口。":"当前空间的 Master 办理目录不可用。";
      } else {
        state.error="暂时无法读取办理目录，请重试。";
      }
    } finally {
      state.busy=false;
      if (masterListForCurrentScope(platform)===state) {
        const scopeOpen=isMasterAttributionRoute() && masterPlatformRead()===platform;
        const listingOpen=scopeOpen && !masterAttributionTarget();
        if (scopeOpen || wasAvailable!==state.available) display();
        if (scopeOpen && platform && state.available && masterAttributionTarget()) void loadMasterAttribution();
        if (listingOpen && firstNew) {
          document.getElementById(masterItemId(firstNew.intake_key,firstNew.ordinal))?.focus();
        }
      }
    }
  }
  function syncMasterListRow(target,item) {
    const row=masterListForCurrentScope(target.platform)?.items.find(row=>row.intake_key===target.key && row.ordinal===target.ordinal);
    if (row) row.attribution=item;
  }
  function masterAttributionTarget() {
    const parts=location.hash.slice(1).split("/");
    if (parts.length!==3) return null;
    let key;
    try { key=decodeURIComponent(parts[1]); } catch { return null; }
    const ordinal=Number(parts[2]);
    if (!key || key.length>256 || !/^[1-9]\d*$/.test(parts[2]) || !Number.isSafeInteger(ordinal)) return null;
    const platform=parts[0]===masterPlatformEntry[0];
    return {key,ordinal,platform,endpoint:"/v1/workbench/master-attribution/"+encodeURIComponent(key)+"/"+ordinal+
      (platform?"?view_scope=platform":"")};
  }
  function masterFact(labels,value) {
    return value==null ? "暂无记录" : Object.hasOwn(labels,value) ? labels[value] : "未识别状态（"+value+"）";
  }
  function masterDispatch(item) {
    return item.state==="confirmed" && item.dispatch_state==="waiting_confirmation" ?
      "等待提交归属" : masterFact(masterDispatchStates,item.dispatch_state);
  }
  function masterSchedulerView(scheduler,claimState) {
    if (!scheduler || ["leased","loaded","accepted","reconciliation_required"].includes(claimState)) return "";
    return '<section class="master-scheduler mt-3" aria-label="候选组调度"><h2 class="h4">候选组调度</h2>'+
      terms([["调度状态",masterFact(masterSchedulerStates,scheduler.state)],
        ["原因",masterFact(masterSchedulerReasons,scheduler.reason)],
        ["档位",masterFact({idle:"空闲",busy:"忙碌"},scheduler.tier)],["优先级",scheduler.priority],
        ["组版本",scheduler.version],["开放时间",scheduler.opened_at==null?null:timestamp(scheduler.opened_at)],
        ["窗口截止",scheduler.deadline==null?null:timestamp(scheduler.deadline)]])+'</section>';
  }
  function masterPlanningResult(plan,release) {
    if (plan?.state!=="awaiting_release") return "";
    const rows=Array.isArray(plan.items)?plan.items:[];
    return '<section class="mt-3" aria-label="规划产物"><h2 class="h4">规划产物</h2>'+
      terms([["状态",release?.state==="released"?"已提交，已放行":"已提交，待执行放行"],["代次",plan.generation],["提交时间",plan.submitted_at==null?null:timestamp(plan.submitted_at)],
        ["规划摘要",plan.proposal_digest]])+
      listing(["规划项","Story","目标","预期"],rows.map(item=>[esc(item.key),esc((item.story_ids??[]).join("、")),
        esc(item.objective),esc(item.expectation)]),"暂无规划条目。","已提交的规划条目")+'</section>';
  }
  const masterReleaseStates={awaiting_target:"待准备合成目标",prepared:"已准备，待授权放行",released:"已放行"};
  // MA-WP2.5 accepts only this frozen observer and the local synthetic refund target.
  const masterRefundFixture={build:"refund-fixture-v1",environment:"synthetic-local",
    asset:{id:"refund-web-observer",version:"1.0.0",digest:"aee6c9bdd8ec185e093113e9206b4f0c560c5a9c2c84aa8a657d649b48f1c4bf"}};
  function masterReleaseEndpoint(item) {
    return Number.isSafeInteger(item?.work_id) && item.work_id>0 && item.claim_state!=="reconciliation_required" &&
      item.planning_result?.state==="awaiting_release"?"/v1/workbench/master-planning/"+item.work_id+"/release":null;
  }
  async function loadMasterRelease(state) {
    state.release=null;
    state.releaseError=null;
    if (state.target.platform) return;
    const endpoint=masterReleaseEndpoint(state.item);
    if (!endpoint) return;
    try {
      const release=await request(endpoint);
      if (release?.proposal_digest===state.item.planning_result.proposal_digest) state.release=release;
    } catch(error) {
      if (![403,404].includes(error.status)) state.releaseError="暂时无法读取放行状态。请刷新后查看。";
    }
  }
  function masterReleaseView(state) {
    const release=state.release;
    if (!release && !state.releaseError) return "";
    const error=state.releaseError?'<p class="text-danger" role="status">'+esc(state.releaseError)+'</p>':"";
    if (!release) return error;
    const fixture=masterRefundFixture;
    const actions=state.refreshRequired?"":
      release.state==="awaiting_target"&&release.can_prepare===true?
        terms([["合成构建",fixture.build],["环境",fixture.environment],["已冻结观察器",fixture.asset.id+" @ "+fixture.asset.version]])+
        '<form id="master-release-actions"><button class="btn btn-primary" type="submit" value="prepare">准备已冻结合成目标</button></form>':
      release.state==="prepared"&&release.can_release===true?
        '<form id="master-release-actions"><label class="form-label" for="master-release-note">放行依据</label>'+
        '<textarea id="master-release-note" name="note" class="form-control mb-2" maxlength="512" required></textarea>'+
        '<button class="btn btn-primary" type="submit" value="release">放行合成执行</button></form>':"";
    const workers=Array.isArray(release.worker_tasks)?release.worker_tasks:[];
    return '<section class="master-release mt-3" aria-label="合成执行放行"><h2 class="h4">合成执行放行</h2>'+
      terms([["状态",masterFact(masterReleaseStates,release.state)],["构建",release.target_build],["环境",release.target_environment],
        ["放行依据摘要",release.release_digest],
        ...(release.archive_notification?[["归档回执",masterFact(masterNotificationStates,release.archive_notification.state)]]:[])])+
      (workers.length?listing(["规划项","执行任务"],workers.map(worker=>[esc(worker.item_key),esc("#"+worker.task_id)]),
        "暂无执行任务。","放行派生任务"):"")+error+actions+'</section>';
  }
  function masterProposalForm(item,stories) {
    const source=item.source;
    const field=(key,label,value,enabled=true)=>'<div'+(enabled?"":" hidden")+'><label class="form-label" for="master-proposal-'+key+'">'+label+'</label>'+
      '<input class="form-control" id="master-proposal-'+key+'" name="'+key+'" value="'+esc(value??"")+'" maxlength="128"'+(enabled?" required":" disabled")+'></div>';
    const destinations=[["existing","已有项目"],["create","新建项目"],["direct","工作空间直属"]];
    const kind=item.kind??(item.project_id?"existing":item.version?"direct":"existing");
    const project=item.project_id??"";
    return '<details class="master-proposal mt-3"><summary>调整归属与 Story</summary><form id="master-attribution-proposal">'+
      '<div class="control-grid"><div><label class="form-label" for="master-proposal-kind">归属方式</label>'+
      '<select class="form-select" id="master-proposal-kind" name="kind">'+destinations.map(([key,label])=>
        '<option value="'+key+'"'+(key===kind?' selected':'')+'>'+label+'</option>').join("")+'</select></div>'+
      field("project_id","项目标识",project,kind!=="direct")+
      field("project_name","新建项目名称",item.project_name,kind==="create")+
      field("source_instance","来源连接",source?.source_instance)+field("external_project","外部项目",source?.external_project)+
      field("iteration","外部迭代",source?.iteration)+'</div>'+
      '<label class="form-label" for="master-proposal-stories">Story 标识（每行一个，最多 32 项）</label>'+
      '<textarea class="form-control mb-3" id="master-proposal-stories" name="story_ids" rows="4" required>'+
      esc(stories.map(story=>story.id).join("\n"))+'</textarea>'+
      '<button type="submit" class="btn btn-primary" name="operation" value="propose">保存归属建议</button></form></details>';
  }
  const workspaceIntegrationStates={
    closed:"关闭",starting:"连接中",connected:"已连接",error:"异常",stopping:"正在停用",
    recovering:"正在恢复连接"
  };
  let workspaceIntegration=null;
  const workspaceCredentialViews=new Map();
  function canManageWorkspaceIntegration() {
    return Boolean(!engineeringMode&&workspaceId&&workspaceAllows("workspace.manage",workspaceId,null,"workspace",workspaceId));
  }
  const workspaceIntegrationPath=space=>"/v1/workbench/workspaces/"+encodeURIComponent(space)+"/service-integrations/dingtalk";
  const workspaceIntegrationCanWrite=data=>typeof data?.configuration_available==="boolean"?data.configuration_available:
    data?.capability_mode==="synthetic_fixture"||(data?.capability_mode==="managed_stream"&&data.application_input_enabled===true);
  const workspaceIntegrationCanReveal=data=>data?.secret_configured===true&&data.credential_reveal_available===true;
  const workspaceIntegrationCanOperate=(data,action)=>{
    if(data?.capability_mode==="synthetic_fixture") return true;
    if(action==="disable") return data?.disable_available===true;
    if(action==="enable") return data?.stream_enable_available===true;
    return action==="preflight"&&data?.preflight_available===true;
  };
  function workspaceIntegrationCredentialMode(data) {
    if(!workspaceIntegrationCanWrite(data)) return "unavailable";
    if(data.enabled||data.binding_generation!=null)
      return ["trusted_binding","verified_binding","verified_configuration"].includes(data.application_identity_mode)?"held":"unavailable";
    return data.connection_status==="closed"&&data.credential_input_enabled===true?"editable":"unavailable";
  }
  const integrationEditorForm=()=>region.querySelector("#workspace-integration-config");
  const workspaceCredentialNames={client_id:"ClientID",client_secret:"AppSecret"};
  function workspaceCredentialControl(data,key,input="") {
    const masked=key==="client_id"?data?.client_id_masked:"••••••••";
    const stored=data?.secret_configured===true;
    if(!input&&!stored) return '<span class="text-secondary">未配置</span>';
    const label=workspaceCredentialNames[key];
    const value='<output data-workspace-credential-value aria-live="off"'+(input?' class="workspace-integration-stored-value"':'')+' hidden></output>';
    return '<div class="workspace-integration-credential" data-workspace-credential="'+key+'">'+
      '<div class="workspace-integration-credential-row">'+(input||
        '<span data-workspace-credential-mask>'+esc(masked||"••••")+'</span>'+value)+
      (input||workspaceIntegrationCanReveal(data)?'<button type="button" class="btn btn-outline-secondary" '+
        'data-workspace-credential-toggle aria-pressed="false" aria-label="显示 '+label+'">显示</button>':"")+'</div>'+
      (input?value:"")+
      '<span class="form-hint" role="status" data-workspace-credential-feedback hidden></span></div>';
  }
  function clearWorkspaceCredential(control) {
    const view=workspaceCredentialViews.get(control);
    if(!view) return;
    workspaceCredentialViews.delete(control);
    view.controller?.abort();
    clearTimeout(view.expiry);
    if(view.input) view.input.type="password";
    if(view.mask) view.mask.hidden=false;
    view.output.textContent="";
    view.output.hidden=true;
    view.feedback.textContent="";
    view.feedback.hidden=true;
    view.toggle.textContent="显示";
    view.toggle.setAttribute("aria-label","显示 "+view.label);
    view.toggle.setAttribute("aria-pressed","false");
    view.toggle.disabled=false;
  }
  function clearWorkspaceIntegrationSecrets() {
    for(const control of workspaceCredentialViews.keys()) clearWorkspaceCredential(control);
  }
  async function toggleWorkspaceCredential(state,toggle) {
    const control=toggle.closest("[data-workspace-credential]");
    const key=control.dataset.workspaceCredential;
    const label=workspaceCredentialNames[key];
    if(!label) return;
    if(workspaceCredentialViews.has(control)){clearWorkspaceCredential(control);return;}
    const input=control.querySelector("input");
    const viewingDraft=Boolean(input?.value);
    const view={toggle,label,input,mask:control.querySelector("[data-workspace-credential-mask]"),
      output:control.querySelector("[data-workspace-credential-value]"),
      feedback:control.querySelector("[data-workspace-credential-feedback]"),state,revision:state.data?.revision};
    workspaceCredentialViews.set(control,view);
    const show=()=>{
      toggle.textContent="隐藏";
      toggle.setAttribute("aria-label","隐藏 "+label);
      toggle.setAttribute("aria-pressed","true");
      view.expiry=setTimeout(()=>clearWorkspaceCredential(control),30000);
    };
    if(viewingDraft){input.type="text";show();return;}
    if(!workspaceIntegrationCanReveal(state.data)){
      clearWorkspaceCredential(control);
      view.feedback.hidden=false;
      view.feedback.textContent=state.data?.secret_configured?"当前无法读取已保存值。":"请先输入"+label+"。";
      return;
    }
    const controller=new AbortController();
    view.controller=controller;
    toggle.disabled=true;
    view.feedback.hidden=false;
    view.feedback.textContent="正在读取已保存值…";
    try {
      const result=await request(workspaceIntegrationPath(state.space)+"/credentials/reveal",
        {expected_revision:view.revision},undefined,controller.signal);
      if(controller.signal.aborted||workspaceCredentialViews.get(control)!==view||!control.isConnected||
         workspaceIntegration!==state||state.data?.revision!==view.revision||input?.value) return;
      if(result?.revision!==view.revision||typeof result[key]!=="string"||!result[key])
        throw new Error("invalid credential projection");
      if(view.mask) view.mask.hidden=true;
      view.output.textContent=(input?"已保存值：":"")+result[key];
      view.output.hidden=false;
      view.feedback.hidden=true;
      view.feedback.textContent="";
      show();
    } catch(error) {
      if(workspaceCredentialViews.get(control)===view&&!controller.signal.aborted){
        clearWorkspaceCredential(control);
        view.feedback.hidden=false;
        view.feedback.textContent=error.status===409?"凭据已更新，请刷新后再查看。":
          [401,403,404].includes(error.status)?"当前会话无法查看该凭据。":"暂时无法查看凭据，请重试。";
      }
    } finally {
      if(workspaceCredentialViews.get(control)===view){
        if(view.output.hidden&&!view.expiry) clearWorkspaceCredential(control);
        else {view.controller=null;toggle.disabled=false;}
      }
    }
  }
  new MutationObserver(()=>{
    for(const control of workspaceCredentialViews.keys()){
      if(!control.isConnected) clearWorkspaceCredential(control);
    }
  }).observe(region,{childList:true,subtree:true});
  window.addEventListener("pagehide",clearWorkspaceIntegrationSecrets);
  document.addEventListener("visibilitychange",()=>{
    if(document.visibilityState==="hidden") clearWorkspaceIntegrationSecrets();
  });
  region.addEventListener("input",event=>{
    const control=event.target.closest("[data-workspace-credential]");
    const view=workspaceCredentialViews.get(control);
    if(view&&(view.controller||!view.output.hidden)) clearWorkspaceCredential(control);
    if(control){
      const feedback=control.querySelector("[data-workspace-credential-feedback]");
      feedback.hidden=true;
      feedback.textContent="";
    }
  });
  function confirmWorkspaceIntegrationSwitch() {
    const state=workspaceIntegration;
    const form=integrationEditorForm();
    if(!state||!form) return true;
    if(state.writing) {
      notice("配置正在保存，请等待当前操作返回。");
      return false;
    }
    clearWorkspaceIntegrationSecrets();
    const secretInput=form.elements.namedItem("client_secret");
    const clientInput=form.elements.namedItem("client_id");
    if(form.elements.namedItem("display_name").value===(state.data?.display_name||"")&&
      !secretInput?.value&&!clientInput?.value) return true;
    return new Promise(resolve=>{
      dialog.addEventListener("close",()=>{
        const discard=dialog.returnValue==="discard-integration";
        if(discard&&secretInput) secretInput.value="";
        if(discard&&clientInput) clientInput.value="";
        resolve(discard);
      },{once:true});
      dialog.returnValue="";
      dialogContent("放弃未保存的配置？",'<p>切换工作空间会放弃当前编辑。</p>'+
        '<div class="cluster"><button type="button" class="btn btn-outline-secondary" data-integration-choice="continue-integration">继续编辑</button>'+
        '<button type="button" class="btn btn-primary" data-integration-choice="discard-integration">放弃并切换</button></div>');
      for(const button of dialog.querySelectorAll("[data-integration-choice]"))
        button.addEventListener("click",()=>dialog.close(button.dataset.integrationChoice),{once:true});
    });
  }
  function syncWorkspaceIntegration(page) {
    const actor=accountIdentity?.principal_id;
    const space=workspaceId;
    const active=actor&&canManageWorkspaceIntegration()&&page===serviceIntegrationEntry[0];
    if(active&&workspaceIntegration?.actor===actor&&workspaceIntegration.space===space) return;
    clearWorkspaceIntegrationSecrets();
    workspaceIntegration?.controller.abort();
    workspaceIntegration=null;
    if(!active) return;
    const state={actor,space,controller:new AbortController(),loading:true};
    state.controller.signal.addEventListener("abort",()=>clearTimeout(state.refreshTimer),{once:true});
    workspaceIntegration=state;
    void readWorkspaceIntegration(state);
  }
  async function readWorkspaceIntegration(state,focus="",background=false) {
    if(!background) clearWorkspaceIntegrationSecrets();
    clearTimeout(state.refreshTimer);
    state.loading=true;
    state.error="";
    try {
      state.data=await request(workspaceIntegrationPath(state.space),undefined,undefined,state.controller.signal);
      if(state.data?.workspace_id!==state.space||!Number.isSafeInteger(state.data.revision)||state.data.revision<0)
        throw new Error("invalid integration projection");
    } catch(error) {
      state.data=null;
      state.error=error.status===403?"denied":error.status===404?"unavailable":"failed";
    } finally {
      state.loading=false;
      if(workspaceIntegration===state&&!state.controller.signal.aborted){
        if([...workspaceCredentialViews.values()].some(view=>view.state===state&&(!workspaceIntegrationCanReveal(state.data)||state.data.revision!==view.revision)))
          clearWorkspaceIntegrationSecrets();
        if(background&&!focus) focus=document.activeElement?.dataset.workspaceIntegrationAction;
        display();
        focusWorkspaceIntegrationAction(focus);
        if(!state.editing&&!state.writing&&
          (state.data?.enabled||state.data?.connection_status==="stopping"))
          state.refreshTimer=setTimeout(()=>void readWorkspaceIntegration(state,"",true),6000);
      }
    }
  }
  function focusWorkspaceIntegrationAction(action) {
    if(!action) return;
    const controls=[...region.querySelectorAll("[data-workspace-integration-action]")];
    (controls.find(button=>button.dataset.workspaceIntegrationAction===action&&!button.disabled)||
      controls.find(button=>button.dataset.workspaceIntegrationAction==="refresh"))?.focus({preventScroll:true});
  }
  function workspaceIntegrationButton(label,action,options="",primary=false) {
    return '<button type="button" class="btn '+(primary?"btn-primary":"btn-outline-secondary")+'" data-workspace-integration-action="'+action+'"'+options+'>'+label+'</button>';
  }
  function workspaceIntegrationForm(state,workspaceName) {
    const data=state.data;
    const mode=workspaceIntegrationCredentialMode(data);
    const secretConfigured=data.secret_configured===true;
    const requiresAppId=data.configuration_available===true&&data.revision===0;
    const appEditable=mode==="editable"&&data.application_input_enabled===true;
    const appInput=appEditable?'<input type="password" autocomplete="off" spellcheck="false" class="form-control" id="workspace-integration-client-id" '+
      'name="client_id" maxlength="128" aria-describedby="workspace-integration-application-hint"'+
      (data.client_id_masked?' placeholder="'+esc(data.client_id_masked)+'"':"")+(requiresAppId?" required":"")+'>':"";
    const appHelp=appEditable?'<p class="form-hint" id="workspace-integration-application-hint">'+(requiresAppId?"首次保存须填写 ClientID。":
      "留空保留现有 ClientID。更换时须同时填写新应用的 AppSecret。")+'</p>':"";
    const secretInput=mode==="editable"?'<input type="password" autocomplete="new-password" spellcheck="false" class="form-control" id="workspace-integration-client-secret" '+
      'name="client_secret" maxlength="4096" aria-describedby="workspace-integration-secret-hint"'+(secretConfigured?' placeholder="••••••••"':" required")+'>':"";
    const secretHelp=mode==="editable"?'<p class="form-hint" id="workspace-integration-secret-hint">'+
      (secretConfigured?"留空保留现有 AppSecret。输入新值后将替换。":"首次保存须填写 AppSecret。")+'</p>':
      mode==="held"?'<p class="form-hint">停用并释放连接后，可更换应用凭据。</p>':"";
    const field=(label,id,key,input,help)=>'<div>'+(input?'<label for="'+id+'" class="form-label">'+label+'</label>':
      '<p class="form-label">'+label+'</p>')+workspaceCredentialControl(data,key,input)+help+'</div>';
    const application=field("应用 ClientID（AppKey）","workspace-integration-client-id","client_id",appInput,appHelp);
    const credential=field("应用密钥（AppSecret）","workspace-integration-client-secret","client_secret",secretInput,secretHelp);
    const title=data.revision>0?"编辑钉钉机器人配置":"新增钉钉机器人配置";
    return '<div class="workspace-integration-scrim" aria-hidden="true"></div><section class="workspace-integration-drawer" role="dialog" '+
      'aria-labelledby="workspace-integration-editor-title">'+
      '<header><div><h2 id="workspace-integration-editor-title">'+title+'</h2><p>'+esc(workspaceName)+' · Stream 接入</p></div>'+
      workspaceIntegrationButton("×","cancel",' aria-label="关闭配置"')+'</header>'+
      '<form id="workspace-integration-config" data-scope="'+esc(state.actor+" "+state.space)+'" data-credential-editor="'+mode+'">'+
      '<div class="stack workspace-integration-drawer-fields">'+
      '<div><label for="workspace-integration-display-name" class="form-label">机器人显示名</label>'+
      '<input class="form-control" id="workspace-integration-display-name" name="display_name" maxlength="256" required value="'+
      esc(data.display_name||"")+'"></div>'+application+credential+
      (!data.enabled?'<p class="workspace-integration-note">保存后保持关闭。可验证应用凭据，收件需另行启用。</p>':"")+
      '<p role="status" class="mb-0" data-workspace-integration-feedback>'+esc(state.feedback||"")+'</p></div>'+
      '<footer class="cluster">'+workspaceIntegrationButton("取消","cancel")+
      '<button type="submit" class="btn btn-primary">保存配置</button></footer></form></section>';
  }
  function workspaceIntegrationView() {
    const state=workspaceIntegration;
    const name=overview?.workspaces?.find(space=>space.id===workspaceId)?.name||workspaceId;
    const refresh=state?.editing?"":workspaceIntegrationButton("刷新状态","refresh",state?.loading?' disabled':'');
    const writable=workspaceIntegrationCanWrite(state?.data);
    const data=state?.data;
    const config=Boolean(data?.revision>0);
    const stopping=data?.connection_status==="stopping";
    const desired=data?.enabled?"disable":"enable";
    const switchReady=config&&!stopping&&workspaceIntegrationCanOperate(data,desired);
    const switchAction=!data?"":
      workspaceIntegrationButton('<span class="workspace-integration-switch" aria-hidden="true"></span>'+ (data.enabled?"已启用":"已关闭"),desired,
        ' role="switch" aria-checked="'+String(data.enabled===true)+'" aria-label="钉钉机器人启用状态"'+(switchReady?"":' disabled aria-describedby="workspace-integration-enable-hint"'));
    const actions=state?.editing?"":switchAction+(writable?workspaceIntegrationButton(config?"编辑配置":"新增配置","configure","",!config):"");
    const supplemental=!state?.editing?(!stopping&&workspaceIntegrationCanOperate(data,"preflight")?
      workspaceIntegrationButton("验证应用凭据","preflight"):"")+refresh:"";
    const feedback=state?.editing?"":'<p role="status" class="mb-0 '+(state?.ownershipConflict?"alert alert-warning":"")+
      '" data-workspace-integration-feedback>'+esc(state?.feedback||"")+'</p>';
    const unavailableReasons={configuration_missing:"请先保存应用配置。",application_identity_unverified:"请先验证应用凭据。",
      legacy_consumer_active:"此应用已有旧接入连接。请先停用原连接，待释放后再启用。",
      stream_host_unavailable:"连接服务或凭据存储不可用。请联系平台管理员检查。",connection_occupied:"已有连接占用。请等待停用完成后重试。",
      robot_ownership_occupied:"该 ClientID 已在其他工作空间启用或仍在释放连接。请先在原空间停用，待释放后再启用。"};
    const enableReason=stopping?"正在等待收件连接退出。":switchReady?"":
      unavailableReasons[data?.stream_unavailable_reason]||(!config?"保存应用配置后可启用。":"当前暂不可用。请刷新状态后重试。");
    const card=body=>'<section class="card workspace-integration-card" data-connection="'+esc(data?.connection_status||"")+'"><header class="card-header workspace-integration-card-header">'+
      '<div class="workspace-integration-card-title"><span class="workspace-integration-icon" aria-hidden="true">钉</span><div>'+
      '<h2 class="card-title">钉钉机器人</h2><p class="form-hint">启用后，发给机器人的钉钉消息进入当前工作空间，提测请求交由 Master 受理。</p></div></div>'+
      '<div class="cluster">'+actions+'</div></header><div class="card-body"'+(state?.editing?' inert':'')+'>'+
      (state?.ownershipConflict?feedback:"")+body+
      (enableReason?'<p class="workspace-integration-note" id="workspace-integration-enable-hint">'+esc(enableReason)+'</p>':"")+
      (!state?.ownershipConflict?feedback:"")+'</div><footer class="card-footer workspace-integration-footer">'+
      '<p class="form-hint">同一 ClientID 可在多个工作空间登记，全系统同时只能在一个工作空间启用。</p><div class="cluster">'+
      supplemental+'</div></footer></section>'+(state?.editing&&writable?workspaceIntegrationForm(state,name||"未选定"):"");
    const status=(message,warning=false)=>'<p class="'+(warning?"alert alert-warning":"text-secondary")+'" role="status">'+esc(message)+'</p>';
    const footer=body=>'<div class="stack workspace-integration-view">'+
      '<div class="nav nav-tabs workbench-role-tabs" role="tablist" aria-label="集成服务"><button type="button" class="nav-link active" '+
      'id="workspace-integration-dingtalk-tab" role="tab" aria-selected="true" aria-controls="workspace-integration-dingtalk-panel">钉钉机器人</button></div>'+
      '<div id="workspace-integration-dingtalk-panel" role="tabpanel" aria-labelledby="workspace-integration-dingtalk-tab">'+body+'</div></div>';
    if(!state||state.loading&&!data) return footer(card(status("正在读取当前工作空间的服务集成…")));
    if(state.error==="denied") return footer(status("当前账号无权管理此工作空间的服务集成。",true));
    if(state.error==="unavailable") return footer(card(status("当前版本未提供钉钉机器人集成接口。")));
    if(state.error) return footer(card(status("未能读取此工作空间的服务集成。",true)));
    const time=(value,fallback)=>Number.isFinite(value)&&value>0?timestamp(value/1000):fallback;
    const fact=(name,value)=>'<div><dt>'+esc(name)+'</dt><dd>'+value+'</dd></div>';
    const checkLabels={passed:"通过",rejected:"失败：凭据未通过核验",unavailable:"未完成：验证服务不可用"};
    const check=data.credential_storage_unavailable?"凭据不可读取，无法重新连接。请先确认已有密钥可用，再停接并重新保存。":checkLabels[data.credential_check_status];
    const facts='<dl class="control-grid">'+[
      fact("机器人显示名",esc(data.display_name||"未登记")),
      fact("Stream 连接状态",esc(config?(workspaceIntegrationStates[data.connection_status]||"未确认"):"未配置")),
      fact("应用身份",esc(data.identity_status==="verified"?"已核验应用":data.application_identity_mode==="trusted_binding"?"由受信部署绑定提供":"待核验")),
      fact("最近成功连接",esc(time(data.last_connected_at_ms,"暂无记录"))),
      fact("最近收到新消息",esc(time(data.last_message_at_ms,"暂无新消息记录"))),
      fact("接入方式","Stream"),
      fact("应用 ClientID（AppKey）",workspaceCredentialControl(data,"client_id")),
      fact("应用密钥（AppSecret）",workspaceCredentialControl(data,"client_secret")),
      fact("最近应用凭据验证",esc(check?check+" · "+time(data.last_credential_check_at_ms,"时间未记录"):"当前配置尚未验证"))
    ].join("")+'</dl>';
    return footer(card((config?"":'<p class="form-hint mb-3">当前工作空间尚未配置钉钉机器人。</p>')+facts));
  }
  region.addEventListener("click",event=>{
    const action=event.target.closest("[data-workspace-integration-action]")?.dataset.workspaceIntegrationAction;
    const state=workspaceIntegration;
    if(!state||state.loading||state.writing) return;
    const credentialToggle=event.target.closest("[data-workspace-credential-toggle]");
    if(credentialToggle){void toggleWorkspaceCredential(state,credentialToggle);return;}
    if(!action) return;
    if(action==="refresh"){
      void readWorkspaceIntegration(state,"refresh");
      display();
      return;
    }
    if(action==="configure"||action==="cancel"){
      if(!workspaceIntegrationCanWrite(state.data)) return;
      clearWorkspaceIntegrationSecrets();
      clearTimeout(state.refreshTimer);
      const secret=integrationEditorForm()?.elements.namedItem("client_secret");
      if(secret) secret.value="";
      const client=integrationEditorForm()?.elements.namedItem("client_id");
      if(client) client.value="";
      state.editing=action==="configure";
      state.conflicted=false;
      if(state.editing){state.feedback="";state.ownershipConflict=false;}
      display();
      if(state.editing) integrationEditorForm()?.elements.namedItem("display_name")?.focus();
      else void readWorkspaceIntegration(state,"configure");
      return;
    }
    if(workspaceIntegrationCanOperate(state.data,action)) void applyWorkspaceIntegrationAction(state,action);
  });
  region.addEventListener("keydown",event=>{
    if(event.key==="Escape"&&!dialog.open&&event.target.closest(".workspace-integration-drawer")){
      event.preventDefault();
      region.querySelector('.workspace-integration-drawer [data-workspace-integration-action="cancel"]')?.click();
    }
  });
  region.addEventListener("submit",event=>{
    if(event.target.id!=="workspace-integration-config") return;
    event.preventDefault();
    if(workspaceIntegrationCanWrite(workspaceIntegration?.data))
      void applyWorkspaceIntegrationAction(workspaceIntegration,"save",event.target);
  });
  async function applyWorkspaceIntegrationAction(state,action,form) {
    if(state.loading||state.writing||action==="save"&&state.conflicted) return;
    const path=workspaceIntegrationPath(state.space);
    const data=state.data;
    const body=action==="save"?{display_name:String(new FormData(form).get("display_name")).trim(),expected_revision:data.revision}:
      action==="enable"?{operation:action,expected_revision:data.revision}:
      action==="disable"?{operation:action,expected_generation:data.binding_generation,expected_epoch:data.connection_epoch}:
      {operation:action};
    if(action==="save"&&(!body.display_name||new TextEncoder().encode(body.display_name).length>256)){
      region.querySelector("[data-workspace-integration-feedback]").textContent="请填写机器人显示名，最多 256 个 UTF-8 字节。";
      return;
    }
    const secretInput=action==="save"?form.elements.namedItem("client_secret"):null;
    const clientInput=action==="save"?form.elements.namedItem("client_id"):null;
    const rotating=workspaceIntegrationCredentialMode(data)==="editable"&&Boolean(secretInput?.value);
    if(clientInput?.value&&data.application_input_enabled===true&&workspaceIntegrationCredentialMode(data)==="editable") {
      const clientId=clientInput.value.trim();
      if(!/^[a-zA-Z0-9_.-]{1,128}$/.test(clientId)){
        region.querySelector("[data-workspace-integration-feedback]").textContent="请输入有效的应用 ClientID。";
        clientInput.focus();
        return;
      }
      if(data.configuration_available===true&&!rotating){
        region.querySelector("[data-workspace-integration-feedback]").textContent="填写 ClientID 时请同时输入该应用的密钥。";
        secretInput?.focus();
        return;
      }
      body.client_id=clientId;
    }
    if(rotating) {
      const secret=secretInput.value;
      if(!secret.trim()||new TextEncoder().encode(secret).length>4096||/\p{Cc}/u.test(secret)){
        region.querySelector("[data-workspace-integration-feedback]").textContent="请输入有效的应用密钥，最多 4096 个 UTF-8 字节。";
        secretInput.focus();
        return;
      }
      body.client_secret=secret;
    }
    if(action==="disable"&&(!Number.isSafeInteger(body.expected_generation)||!Number.isSafeInteger(body.expected_epoch))) return;
    const feedback=region.querySelector("[data-workspace-integration-feedback]");
    clearWorkspaceIntegrationSecrets();
    const controls=[...region.querySelectorAll("[data-workspace-integration-action], [data-workspace-credential-toggle], #workspace-integration-config input, #workspace-integration-config button")];
    clearTimeout(state.refreshTimer);
    state.writing=true;
    state.ownershipConflict=false;
    for(const control of controls) control.disabled=true;
    feedback.textContent="正在提交…";
    try {
      const submission=request(action==="save"?path:path+"/operations",body,undefined,state.controller.signal,action==="save"?"PUT":"POST");
      if(secretInput) secretInput.value="";
      if(rotating) delete body.client_secret;
      const result=await submission;
      if(workspaceIntegration!==state) return;
      if(result?.workspace_id!==state.space) throw new Error("invalid workspace connection mutation");
      state.data=result;
      state.editing=false;
      state.feedback=({save:"配置已保存。",preflight:"应用凭据验证通过。Stream 连接状态另行显示。",
        enable:"启用请求已登记。",disable:"停用请求已登记。"})[action];
    } catch(error) {
      if(workspaceIntegration!==state||state.controller.signal.aborted) return;
      state.conflicted=action==="save"&&error.status===409;
      state.ownershipConflict=error.status===409&&error.code==="robot_ownership_occupied";
      state.feedback=action==="preflight"?(error.status===409?"应用凭据验证失败：配置已变化，请刷新后重试。":
        error.code==="credential_check_rejected"||[400,422].includes(error.status)?"应用凭据验证失败：请核对 ClientID 和 AppSecret。":
        [401,403,404].includes(error.status)?"应用凭据验证失败：当前没有可验证的配置或权限。":
        "应用凭据验证未完成：验证服务暂时不可用。Stream 连接状态另行显示。"):
        state.conflicted?"配置修订已变化。请取消草稿，核对当前配置后重新编辑。":
        state.ownershipConflict?
        "该钉钉机器人已在其他工作空间启用。请先在原空间关闭后再启用。":error.status===409?
        "此配置或连接已变化。请核对回读状态。":error.status===403||error.status===404?
        "当前工作空间没有可用的办理权限或配置。":[400,422].includes(error.status)?
        "配置或连接参数未通过校验。":
        "暂未确认操作结果。请核对当前状态。";
    } finally {
      state.writing=false;
      for(const control of controls) control.disabled=false;
    }
    if(workspaceIntegration===state&&!state.controller.signal.aborted){
      await readWorkspaceIntegration(state,action==="save"?"configure":action);
      if(state.editing){
        const editor=integrationEditorForm();
        if(state.conflicted&&editor) editor.querySelector('button[type="submit"]').disabled=true;
        editor?.elements.namedItem("display_name")?.focus();
      }
    }
  }
  const runtimeAuthorizationApi="/v1/workbench/runtime-authorization";
  let runtimeAuthorizationState=null;
  let runtimeAuthorizationRequest=null;
  const runtimeList=value=>Array.isArray(value)?value:[];
  const runtimeText=value=>esc(value==null||value===""?"未记录":
    typeof value==="object"?JSON.stringify(value):String(value));
  function runtimeScope(page) {
    if(page===authorizationPlatformEntry[0]) return {scope_kind:"platform"};
    const projectId=new URLSearchParams(location.search).get("authorization_project");
    return {scope_kind:projectId?"project":"workspace",workspace_id:workspaceId,...(projectId?{project_id:projectId}:{})};
  }
  const runtimePath=(path,scope)=>runtimeAuthorizationApi+path+(scope?"?"+new URLSearchParams(scope):"");
  const runtimeGet=(path,scope,signal)=>request(runtimePath(path,scope),undefined,undefined,signal);
  const runtimeRequestParam="authorization_request";
  function syncRuntimeAuthorization(page) {
    const identity=accountIdentity?.principal_id;
    const sameRequest=runtimeAuthorizationRequest?.identity===identity&&
      runtimeAuthorizationRequest?.href===location.href;
    if(runtimeAuthorizationRequest&&!sameRequest){
      runtimeAuthorizationRequest.controller.abort();
      runtimeAuthorizationRequest=null;
      if(dialog.open&&dialog.dataset.runtimeAuthorization) dialog.close();
    }
    const requested=runtimeId(new URLSearchParams(location.search).get(runtimeRequestParam));
    if(identity&&!engineeringMode&&requested&&!runtimeAuthorizationRequest&&!dialog.open)
      void readRuntimeRequest(requested);
    const active=identity&&!engineeringMode&&[authorizationPlatformEntry[0],authorizationWorkspaceEntry[0]].includes(page)&&navPageAllowed(page);
    const scope=active?runtimeScope(page):null;
    const key=scope&&(scope.scope_kind==="platform"||scope.workspace_id)?JSON.stringify([identity,scope]):null;
    if(runtimeAuthorizationState?.key===key) return;
    runtimeAuthorizationState?.controller.abort();
    runtimeAuthorizationState=null;
    if(!key) return;
    const state={key,scope,controller:new AbortController(),selected:new Set(),resources:{},filters:{}};
    runtimeAuthorizationState=state;
    void loadRuntimeAuthorization(state);
  }
  async function loadRuntimeAuthorization(state) {
    const signal=state.controller.signal;
    try {
      state.capabilities=await runtimeGet("/capabilities",state.scope,signal);
      if(state.capabilities?.can_read!==true) return;
      const [rules,catalog,requests]=await Promise.allSettled([
        runtimeGet("/rules",state.scope,signal),runtimeGet("/catalog",{...state.scope,...state.filters},signal),
        runtimeGet("/requests",state.scope,signal)
      ]);
      state.rules=rules.value;
      state.catalog=catalog.value;
      state.requests=requests.value;
      state.errors=[rules,catalog,requests].map(result=>result.status==="rejected"?result.reason.message:"");
    } catch(error) {
      state.error=error.status===404?"当前版本未提供运行时授权接口。":error.message;
    } finally {
      if(runtimeAuthorizationState===state&&!signal.aborted) display();
    }
  }
  const runtimeId=value=>/^[1-9][0-9]*$/.test(String(value))?String(value):"";
  function runtimeActionLink(value,title="查看授权请求") {
    const id=runtimeId(value);
    return id?'<button type="button" class="btn btn-outline-secondary btn-sm" data-runtime-request="'+esc(id)+'">'+esc(title)+'</button>':"";
  }
  function runtimeSourceLinks(items) {
    return [...new Set(runtimeList(items).map(item=>runtimeId(item?.request_id??item)))].filter(Boolean)
      .map(id=>runtimeActionLink(id)).join(" ");
  }
  const runtimeButton=(name,action,value="")=>'<button class="btn btn-outline-secondary" type="button" data-runtime-action="'+
    esc(action)+'" data-runtime-value="'+esc(value)+'">'+esc(name)+'</button>';
  const runtimeStatus=(message,warning=false)=>'<p role="status" class="'+(warning?"alert alert-warning":"text-secondary")+'">'+esc(message)+'</p>';
  const runtimeActions=state=>runtimeList(state.catalog?.groups).flatMap(group=>runtimeList(group.actions));
  const runtimeEligible=state=>state.filters.environment_id?
    runtimeActions(state).filter(action=>action.can_select===true).map(action=>action.action_id):[];
  const runtimeOptions=(items,field,selected)=>runtimeList(items).map(item=>{
    const id=typeof item==="string"?item:item[field]??item.id;
    return '<option value="'+esc(id||"")+'"'+(id===selected?' selected':'')+'>'+esc(item.title||item.name||item.label||id||"")+'</option>';
  }).join("");
  function runtimeEditor(state) {
    if(!state.editing) return runtimeButton("新建规则","new");
    const eligible=new Set(runtimeEligible(state));
    const templateOptions=runtimeList(state.catalog?.templates).map(template=>
      '<option value="'+esc(template.template_id??template.id)+'">'+esc(template.title||template.name)+'</option>').join("");
    const groups=runtimeList(state.catalog?.groups).map((group,index)=>{
      const actions=runtimeList(group.actions);
      const groupItems=actions.filter(action=>eligible.has(action.action_id));
      const selected=groupItems.filter(action=>state.selected.has(action.action_id)).length;
      return '<fieldset class="runtime-auth-group"><legend><label><input type="checkbox" data-runtime-group="'+index+'"'+
        (selected&&selected===groupItems.length?' checked':'')+(selected&&selected<groupItems.length?' data-mixed="true"':'')+
        (!groupItems.length?' disabled':'')+'> '+esc(group.title||group.name)+' <span data-runtime-group-count>'+selected+
        ' / '+groupItems.length+'</span></label></legend>'+actions.map(action=>{
        const id=action.action_id;
        const requirements=runtimeList(action.required_resource_fields);
        return '<div class="runtime-auth-action" data-runtime-search="'+esc([action.title,action.reason,id].join(" ").toLowerCase())+'">'+
          '<label><input type="checkbox" data-runtime-select="'+esc(id)+'"'+(state.selected.has(id)?" checked":"")+
          (eligible.has(id)?"":" disabled")+'> '+esc(action.title||id)+'</label>'+
          (action.reason?'<small class="text-secondary d-block">'+esc(action.reason)+'</small>':"")+
          '<div class="runtime-auth-fields" data-runtime-fields="'+esc(id)+'"'+(state.selected.has(id)?"":" hidden")+'>'+
          requirements.map(field=>{
            const key=typeof field==="string"?field:field.key;
            return '<label class="form-label">'+esc(field.title||field.label||key)+
              '<input class="form-control" required inputmode="numeric" pattern="[1-9][0-9]*"'+(state.selected.has(id)?"":" disabled")+' data-runtime-resource="'+esc(key)+'" data-runtime-for="'+esc(id)+
              '" value="'+esc(state.resources[id]?.[key]||"")+'"></label>';
          }).join("")+'</div></div>';
      }).join("")+'</fieldset>';
    }).join("");
    const form=state.form||{};
    const caps=state.capabilities;
    return '<form id="runtime-auth-draft" class="runtime-auth-editor">'+
      '<div class="runtime-auth-fields"><label>规则名称<input class="form-control" name="name" required maxlength="128" value="'+esc(form.name||"")+'"></label>'+
      '<label>智能体<select class="form-select" name="agent_id"><option value="">任一适用实例</option>'+runtimeOptions(caps.agents,"agent_id",state.filters.agent_id)+'</select></label>'+
      '<label>角色<select class="form-select" name="role_id"><option value="">选择角色</option>'+runtimeOptions(caps.roles,"role_id",state.filters.role_id)+'</select></label>'+
      '<div><label for="runtime-auth-environment">环境</label><select class="form-select" id="runtime-auth-environment" name="environment_id" required><option value="">选择环境</option>'+runtimeOptions(caps.environments,"environment_id",state.filters.environment_id)+'</select></div>'+
      '<label>到期时间<input type="datetime-local" class="form-control" name="expires_at" required value="'+esc(form.expires_at||"")+'"></label>'+
      '<label>模板<select class="form-select" data-runtime-template><option value="">选择模板</option>'+templateOptions+'</select></label>'+
      '<label>搜索动作<input class="form-control" type="search" data-runtime-search-input value="'+esc(state.search||"")+'"></label></div>'+
      '<div class="cluster">'+runtimeButton("全选可预授权项","select-all")+runtimeButton("清空所选","clear")+
      '<span role="status" data-runtime-count></span></div>'+
      runtimeStatus(state.filters.environment_id?"当前每条规则适用一个已登记动作。":"请先选择环境，再勾选该环境的已登记动作。")+groups+
      '<p role="status" data-runtime-feedback>'+esc(state.editorError||"")+'</p>'+
      '<div class="cluster"><button class="btn btn-primary" type="submit">预览所选</button>'+
      runtimeButton("取消草稿","cancel")+'</div></form>';
  }
  function runtimeAuthorizationView() {
    const state=runtimeAuthorizationState;
    if(!state) return empty("请选择可查看的工作空间。");
    const projects=runtimeList(overview?.projects).filter(project=>project.workspace_id===workspaceId);
    const scopePicker=state.scope.scope_kind==="platform"?"":'<label>授权范围<select class="form-select" data-runtime-scope>'+
      '<option value="">工作空间（含直属工作）</option>'+projects.map(project=>'<option value="'+esc(project.id)+'"'+
      (project.id===state.scope.project_id?' selected':'')+'>'+esc(project.name)+'</option>').join("")+
      '</select></label>';
    if(state.error) return directoryCard("runtime-auth","运行时授权",scopePicker,runtimeStatus(state.error,true)+runtimeButton("重试","reload"));
    if(!state.capabilities) return directoryCard("runtime-auth","运行时授权",scopePicker,runtimeStatus("正在读取当前授权范围…"));
    if(state.capabilities.can_read!==true) return directoryCard("runtime-auth","运行时授权",scopePicker,runtimeStatus("当前账号无权查看此授权范围。",true));
    const rules=runtimeList(state.rules?.items);
    const requests=runtimeList(state.requests?.items);
    return directoryCard("runtime-auth","运行时授权",scopePicker,
      '<div class="card-body">'+(state.capabilities.can_configure===true&&state.catalog?runtimeEditor(state):"")+
      (state.errors?.[1]?runtimeStatus(state.errors[1],true):"")+'</div>'+
      (state.errors?.[0]?runtimeStatus(state.errors[0],true):listing(["规则","环境","角色","动作","版本","到期","状态","最近使用"],
        rules.map(rule=>[runtimeButton(rule.name||"查看规则","rule",rule.id),runtimeText(rule.environment_id),
          runtimeText(rule.role_id||rule.agent_id),runtimeText(rule.action_summary||rule.actions),runtimeText(rule.version),
          runtimeText(runtimeDate(rule.expires_at)),runtimeText(rule.state),runtimeText(runtimeDate(rule.last_used_at))]),
        "此范围暂无可见的规则。","运行时授权规则"))+
      (state.rules?.next?runtimeButton("加载更多规则","more-rules"):"")+
      '<div class="card-body"><h2 class="h5">授权请求</h2>'+
      (state.errors?.[2]?runtimeStatus(state.errors[2],true):listing(["请求","状态"],requests.map(item=>[
        runtimeActionLink(item.request_id,item.title||"查看授权请求 #"+item.request_id),runtimeText(runtimeDecisionLabel(item.state))]),"此范围暂无可见的授权请求。","授权请求"))+
      (state.requests?.next?runtimeButton("加载更多请求","more-requests"):"")+'</div>');
  }
  function runtimeDate(value) {
    return Number.isFinite(value)?new Date(value*1000).toLocaleString("zh-CN",{timeZone:"Asia/Shanghai"}):value;
  }
  function updateRuntimeEditor() {
    const state=runtimeAuthorizationState, form=$("#runtime-auth-draft");
    if(!state||!form) return;
    for(const field of form.querySelectorAll("[data-runtime-select]")) field.checked=state.selected.has(field.dataset.runtimeSelect);
    for(const resource of form.querySelectorAll("[data-runtime-fields]")){
      resource.hidden=!state.selected.has(resource.dataset.runtimeFields);
      for(const field of resource.querySelectorAll("input")) field.disabled=resource.hidden;
    }
    const eligible=new Set(runtimeEligible(state));
    for(const group of form.querySelectorAll("[data-runtime-group]")){
      const actions=runtimeList(state.catalog.groups[Number(group.dataset.runtimeGroup)]?.actions)
        .filter(action=>eligible.has(action.action_id));
      const count=actions.filter(action=>state.selected.has(action.action_id)).length;
      group.checked=count>0&&count===actions.length;
      group.indeterminate=count>0&&count<actions.length;
      group.parentElement.querySelector("[data-runtime-group-count]").textContent=count+" / "+actions.length;
    }
    for(const action of form.querySelectorAll("[data-runtime-search]"))
      action.hidden=!(action.dataset.runtimeSearch||"").includes((state.search||"").trim().toLowerCase());
    form.querySelector("[data-runtime-count]").textContent="已选择 "+state.selected.size+" 项";
  }
  function runtimeOpenDialog(title,html) {
    dialogContent(title,html+'<p data-runtime-dialog-status role="status"></p><div class="cluster">'+
      btn("关闭","dialog_close")+'</div>');
    dialog.dataset.runtimeAuthorization="true";
  }
  dialog.addEventListener("close",()=>{
    if(!dialog.dataset.runtimeAuthorization) return;
    delete dialog.dataset.runtimeAuthorization;
    const requestState=runtimeAuthorizationRequest;
    requestState?.controller.abort();
    runtimeAuthorizationRequest=null;
    if(requestState) requestAnimationFrame(()=>{
      if(runtimeAuthorizationRequest||location.href!==requestState.href) return;
      const url=new URL(location.href);
      url.searchParams.delete(runtimeRequestParam);
      history.replaceState(history.state,"",url);
      if(requestState.refreshSummary&&route()==="workspaces"){
        const opener=document.activeElement;
        void loadSummary().then(()=>{
          if(dialog.open||route()!=="workspaces"||location.href!==url.href||opener?.isConnected||
            document.activeElement!==document.body) return;
          const heading=$("#summary-todos-title");
          const button=heading?.closest("section")?.querySelector('[data-runtime-request="'+requestState.id+'"]');
          (button||heading)?.focus({preventScroll:true});
        });
      }
    });
  });
  function runtimeReference(reference) {
    if(typeof reference?.href!=="string") return "";
    try {
      const url=new URL(reference.href,location.origin);
      if(url.origin===location.origin&&url.pathname===location.pathname)
        return '<a href="'+esc(url.href)+'" data-runtime-source>'+esc(reference.title||"查看原出处")+'</a>';
    } catch {}
    return "";
  }
  const runtimeFact=value=>value!=null&&value!==""?(typeof value==="object"?JSON.stringify(value):String(value)):"未记录";
  const runtimeDecisionLabel=value=>({allowed:"已授权",existing_exception:"需沿原权源办理",
    pending:"待决定",awaiting_decision:"待决定",approve:"已批准本次",approved:"已批准本次",deny:"已拒绝",
    denied:"已拒绝",expired:"已到期",revoked:"已撤回",succeeded:"执行已完成",unknown:"待查证",no_effect:"未产生效果"})[value]||value;
  function runtimeDecisionAvailable(state,item) {
    return item.can_decide===true&&Number.isSafeInteger(item.version)&&item.version>0&&
      typeof item.parameter_digest==="string"&&item.parameter_digest.length>0&&
      item.version!==state.blockedVersion&&(!Number.isFinite(item.expires_at)||item.expires_at>Date.now()/1000);
  }
  function runtimeDecisionForm(state,item) {
    if(!runtimeDecisionAvailable(state,item)) return "";
    return '<form id="runtime-auth-decision" class="mt-3">'+
      '<label class="form-label" for="runtime-auth-decision-basis">办理依据</label>'+
      '<textarea id="runtime-auth-decision-basis" class="form-control mb-2" name="basis" maxlength="500"'+
      (item.basis_required===true?' required':'')+'>'+esc(state.basis||"")+'</textarea>'+
      '<div class="cluster"><button class="btn btn-primary" type="submit" name="choice" value="approve">仅批准本次</button>'+
      '<button class="btn btn-outline-secondary" type="submit" name="choice" value="deny">拒绝本次</button></div></form>';
  }
  function renderRuntimeRequest(state,item) {
    state.item=item;
    clearTimeout(state.expiryTimer);
    if(runtimeDecisionAvailable(state,item)&&Number.isFinite(item.expires_at)) {
      state.expiryTimer=setTimeout(()=>{
        if(runtimeAuthorizationRequest===state&&!state.busy&&!runtimeDecisionAvailable(state,item))
          void refreshRuntimeRequest(state);
      },Math.min(2147483647,Math.max(0,item.expires_at*1000-Date.now()+25)));
    }
    runtimeOpenDialog("运行时授权请求",terms([
      ["请求",state.id],["版本",runtimeFact(item.version)],["当前状态",runtimeFact(runtimeDecisionLabel(item.state))],
      ["动作",runtimeFact(item.action_title||item.action_id)],["环境",runtimeFact(item.environment_id)],
      ["资源",runtimeFact(item.resource_summary||item.resource_ref||item.resource)],["宿主",runtimeFact(item.host_kind||item.host_id)],
      ["运行",runtimeFact(item.run_id)],["代次",runtimeFact(item.generation)],["操作",runtimeFact(item.operation_id)],
      ["规则版本",runtimeFact(item.rule_version)],["匹配",runtimeFact(({first_match:"首次匹配",reuse:"复用许可",source_required:"需沿原权源办理"})[item.match]||item.match)],
      ["原请求参数",runtimeFact(item.parameter_summary)],["理由",runtimeFact(item.reason)],
      ["影响",runtimeFact(item.effect)],["有效期",runtimeFact(runtimeDate(item.expires_at))]
    ])+'<div class="cluster">'+runtimeReference(item.source)+runtimeReference(item.existing_authority)+'</div>'+
      '<section class="mt-3" aria-label="决定及结果">'+terms([
        ["授权决定",runtimeFact(runtimeDecisionLabel(item.decision))],
        ["宿主回执",runtimeFact(({received:"宿主已接收",source_reported:"源端已回报",host_applied:"宿主已应用",
          waiting_host:"等待原宿主",not_received:"原宿主未接收",unknown:"宿主回执待查证"})[item.host_state]||
          item.host_state||item.host_receipt||(["approve","approved"].includes(item.decision)?"暂无宿主回执":null))],
        ["工具结果",runtimeFact(runtimeDecisionLabel(item.outcome)??item.tool_result)],["效果引用",runtimeFact(item.effect_reference)],
        ["原批准记录",runtimeFact(item.approval_id)]
      ])+'</section>'+
      (state.feedback?runtimeStatus(state.feedback,state.feedbackWarning):"")+
      (item.decision_unavailable_reason?runtimeStatus(item.decision_unavailable_reason):"")+
      runtimeDecisionForm(state,item)+
      runtimeButton("刷新请求","request-refresh",state.id));
    if(state.feedback) {
      const heading=$("#dialog-title");
      heading.setAttribute("tabindex","-1");
      heading.focus({preventScroll:true});
    }
  }
  async function readRuntimeRequest(id) {
    if(!runtimeId(id)) return;
    const url=new URL(location.href);
    url.searchParams.set(runtimeRequestParam,id);
    if(url.href!==location.href) history.replaceState(history.state,"",url);
    const current=runtimeAuthorizationRequest;
    if(current?.id===id&&current.href===location.href) {
      if(!current.busy) await refreshRuntimeRequest(current);
      return;
    }
    current?.controller.abort();
    const state={id,identity:accountIdentity?.principal_id,href:location.href,controller:new AbortController(),
      idempotencyKeys:new Map()};
    state.controller.signal.addEventListener("abort",()=>clearTimeout(state.expiryTimer),{once:true});
    runtimeAuthorizationRequest=state;
    await refreshRuntimeRequest(state);
  }
  async function refreshRuntimeRequest(state) {
    const {id}=state;
    clearTimeout(state.expiryTimer);
    const ticket=state.readTicket=(state.readTicket||0)+1;
    runtimeOpenDialog("运行时授权请求",runtimeStatus("正在读取请求及当前办理能力…"));
    try {
      const {item}=await runtimeGet("/requests/"+encodeURIComponent(id),null,state.controller.signal);
      if(runtimeAuthorizationRequest!==state||state.readTicket!==ticket||state.controller.signal.aborted) return;
      if(runtimeId(item?.request_id)!==id) throw new Error("服务未返回对应的请求。");
      renderRuntimeRequest(state,item);
    } catch(error) {
      if(runtimeAuthorizationRequest===state&&state.readTicket===ticket&&!state.controller.signal.aborted)
        runtimeOpenDialog("运行时授权请求",(state.feedback?runtimeStatus(state.feedback,state.feedbackWarning):"")+
          runtimeStatus(error.message,true)+runtimeButton("重新读取请求","request-refresh",id));
    }
  }
  async function submitRuntimeDecision(form,choice) {
    const state=runtimeAuthorizationRequest;
    const item=state?.item;
    if(!item||state.busy||!["approve","deny"].includes(choice)||!runtimeDecisionAvailable(state,item)) {
      if(item&&!state.busy) await refreshRuntimeRequest(state);
      return;
    }
    const basis=String(new FormData(form).get("basis")||"").trim();
    if(new TextEncoder().encode(basis).length>500) {
      dialog.querySelector("[data-runtime-dialog-status]").textContent="办理依据最多可提交 500 个 UTF-8 字节。";
      form.elements.namedItem("basis").focus();
      return;
    }
    const signature=JSON.stringify([item.version,item.parameter_digest,choice,basis]);
    if(!state.idempotencyKeys.has(signature)) state.idempotencyKeys.set(signature,crypto.randomUUID());
    const body={expected_version:item.version,parameter_digest:item.parameter_digest,choice,
      idempotency_key:state.idempotencyKeys.get(signature),...(basis?{basis}:{})};
    state.basis=basis;
    state.busy=true;
    state.refreshSummary=true;
    for(const control of form.elements) control.disabled=true;
    dialog.querySelector("[data-runtime-dialog-status]").textContent="正在提交决定…";
    try {
      await request(runtimePath("/requests/"+encodeURIComponent(state.id)+"/decision"),body,undefined,state.controller.signal);
      state.feedback="服务已接收提交。当前决定、宿主回执和工具结果以回读为准。";
      state.feedbackWarning=false;
    } catch(error) {
      if(runtimeAuthorizationRequest!==state||state.controller.signal.aborted) return;
      state.feedbackWarning=true;
      if(error.status===409) {
        state.blockedVersion=item.version;
        state.feedback="请求已由其他操作处理或版本已变化，正在回读最新决定。";
      } else if([403,404,410].includes(error.status)) {
        state.blockedVersion=item.version;
        state.feedback="当前请求已失效或权限已变化，正在重新核对。";
      } else if([400,422].includes(error.status)) {
        state.feedback="服务拒绝本次提交。"+error.message;
      } else {
        state.feedback="暂未确认决定是否已登记。请先查看回读状态。";
      }
    } finally {
      state.busy=false;
    }
    if(runtimeAuthorizationRequest===state&&!state.controller.signal.aborted) await refreshRuntimeRequest(state);
  }
  function runtimeStoreDraft(form,state) {
    state.form=Object.fromEntries(new FormData(form));
    for(const field of form.querySelectorAll("[data-runtime-resource]")){
      const fields=state.resources[field.dataset.runtimeFor]??={};
      fields[field.dataset.runtimeResource]=field.value;
    }
  }
  function runtimeRenderEditor(state,focus) {
    display();
    const form=$("#runtime-auth-draft");
    if(!form) return;
    for(const [key,value] of Object.entries(state.filters)) form.elements.namedItem(key).value=value;
    updateRuntimeEditor();
    if(focus) form.elements.namedItem(focus)?.focus();
  }
  async function runtimeChangeCatalog(state) {
    state.editorError="";
    state.catalogBusy=true;
    const revision=state.catalogRevision=(state.catalogRevision||0)+1;
    try {
      const catalog=await runtimeGet("/catalog",{...state.scope,...state.filters},state.controller.signal);
      if(runtimeAuthorizationState!==state||state.catalogRevision!==revision) return;
      state.catalog=catalog;
      state.selected=new Set(runtimeEligible(state).filter(id=>state.selected.has(id)));
    } catch(error) {
      if(runtimeAuthorizationState===state&&state.catalogRevision===revision) {
        state.editorError=error.message;
        state.catalog={groups:[],templates:[]};
      }
    } finally {
      if(runtimeAuthorizationState===state&&state.catalogRevision===revision) {
        state.catalogBusy=false;
        runtimeRenderEditor(state,state.filterFocus);
      }
    }
  }
  function runtimeNewDraft(state,rule=null) {
    state.editing=true;
    state.editorError="";
    state.search="";
    state.filters=Object.fromEntries(["agent_id","role_id","environment_id"].filter(key=>rule?.[key]).map(key=>[key,rule[key]]));
    const expires=Number.isFinite(rule?.expires_at)?new Date((rule.expires_at-new Date(rule.expires_at*1000).getTimezoneOffset()*60)*1000)
      .toISOString().slice(0,16):"";
    state.form={name:"",expires_at:expires};
    const actions=runtimeList(rule?.actions);
    state.selected=new Set(actions.map(action=>action.action_id));
    state.resources=Object.fromEntries(actions.filter(action=>action.resource).map(action=>[action.action_id,{...action.resource}]));
    state.filterFocus="name";
    if(dialog.open) dialog.close();
    runtimeRenderEditor(state,"name");
    void runtimeChangeCatalog(state);
  }
  async function runtimePreview(form,state) {
    if(state.previewBusy) return;
    if(state.catalogBusy||state.selected.size!==1) {
      form.querySelector("[data-runtime-feedback]").textContent=state.catalogBusy?"正在核对可授权项。":"请选择一个当前环境中的登记动作。";
      return;
    }
    const draft={
      ...state.scope,...state.filters,name:state.form.name.trim(),
      expires_at:state.form.expires_at?Date.parse(state.form.expires_at)/1000:null,
      catalog_version:state.catalog.catalog_version,
      actions:[...state.selected].map(action_id=>({action_id,resource:state.resources[action_id]||{}}))
    };
    state.previewBusy=true;
    try {
      const preview=await request(runtimePath("/rules/preview"),draft,undefined,state.controller.signal);
      if(runtimeAuthorizationState!==state||!form.isConnected) return;
      const denied=runtimeList(preview?.rejected);
      state.preview={draft,preview,key:crypto.randomUUID()};
      runtimeOpenDialog("授权预览",terms([
        ["范围",runtimeFact(preview?.scope||draft.scope_kind)],["环境",runtimeFact(draft.environment_id)],
        ["角色或实例",runtimeFact(draft.role_id||draft.agent_id)],["到期",runtimeFact(runtimeDate(draft.expires_at))],
        ["动作和资源",runtimeFact(preview?.normalized||draft.actions)],["拒绝项",denied.length?runtimeFact(denied):"无"]
      ])+(preview?.diff?'<details><summary>展开差异</summary><pre class="text-wrap">'+esc(JSON.stringify(preview.diff,null,2))+'</pre></details>':"")+
        (preview?.preview_digest&&denied.length===0?runtimeButton("发布规则","publish"):""));
    } catch(error) {
      if(form.isConnected) form.querySelector("[data-runtime-feedback]").textContent=error.message;
    } finally { state.previewBusy=false; }
  }
  async function runtimeRule(state,id) {
    runtimeOpenDialog("授权规则",runtimeStatus("正在读取规则及版本…"));
    const modalBody=$("#dialog-body").firstElementChild;
    const {item:rule}=await runtimeGet("/rules/"+encodeURIComponent(id),null,state.controller.signal);
    if(runtimeAuthorizationState!==state||!dialog.open||!modalBody?.isConnected) return;
    if(runtimeId(rule?.id)!==id) throw new Error("服务未返回对应的规则。");
    state.openRule=rule;
    runtimeOpenDialog(rule.name||"授权规则",terms([
      ["版本",runtimeFact(rule.version)],["环境",runtimeFact(rule.environment_id)],["角色或实例",runtimeFact(rule.role_id||rule.agent_id)],
      ["动作和资源",runtimeFact(rule.actions)],["状态",runtimeFact(rule.state)],["到期",runtimeFact(runtimeDate(rule.expires_at))]
    ])+(runtimeList(rule.history).length?'<details><summary>历史版本</summary><pre class="text-wrap">'+
      esc(JSON.stringify(rule.history,null,2))+'</pre></details>':"")+
      (state.capabilities.can_configure===true?'<div class="cluster">'+runtimeButton("复制为草稿","copy")+
        (rule.can_withdraw===true?runtimeButton("撤回规则","confirm-withdraw"):"")+'</div>':""));
  }
  async function runtimeWriteRule(state,action) {
    if(state.saving) return;
    state.saving=true;
    const submit=$(`[data-runtime-action="${action}"]`);
    if(submit) submit.disabled=true;
    try {
      if(action==="publish"){
        const {draft,preview,key}=state.preview;
        await request(runtimePath("/rules"),{...draft,preview_digest:preview.preview_digest,idempotency_key:key},undefined,state.controller.signal);
      } else {
        const rule=state.openRule;
        await request(runtimePath("/rules/"+encodeURIComponent(rule.id)+"/withdraw"),
          {expected_version:rule.version},undefined,state.controller.signal);
      }
      if(runtimeAuthorizationState!==state) return;
      dialog.close();
      state.editing=false;
      await loadRuntimeAuthorization(state);
    } finally {
      state.saving=false;
      if(submit?.isConnected) submit.disabled=false;
    }
  }
  function runtimeShowError(error) {
    const target=dialog.open&&dialog.dataset.runtimeAuthorization?dialog.querySelector("[data-runtime-dialog-status]"):null;
    if(target) target.textContent=error.message;
    else notice(error.message);
  }
  async function runtimeHandleAction(control) {
    const action=control.dataset.runtimeAction,value=control.dataset.runtimeValue;
    const state=runtimeAuthorizationState;
    if(action==="request-refresh") return readRuntimeRequest(value);
    if(!state) return;
    if(action==="reload") return loadRuntimeAuthorization(state);
    if(action==="rule") return runtimeRule(state,value);
    if(action==="more-rules"||action==="more-requests"){
      const key=action.slice(5);
      const current=state[key];
      if(!current?.next||state.loadingMore) return;
      state.loadingMore=true;
      try {
        const next=await runtimeGet("/"+key,{...state.scope,after:current.next},state.controller.signal);
        state[key]={...next,items:[...runtimeList(current.items),...runtimeList(next?.items)]};
        if(runtimeAuthorizationState===state) display();
      } finally { state.loadingMore=false; }
      return;
    }
    if(state.capabilities?.can_configure!==true) return;
    if(action==="new") return runtimeNewDraft(state);
    if(action==="copy") return runtimeNewDraft(state,state.openRule);
    if(action==="cancel"){ state.editing=false; display(); return; }
    if(action==="confirm-withdraw") {
      runtimeOpenDialog("撤回授权规则",terms([["规则",state.openRule.name],["版本",runtimeFact(state.openRule.version)]])+
        runtimeButton("确认撤回","withdraw"));
      return;
    }
    if(action==="publish"||action==="withdraw") return runtimeWriteRule(state,action);
    if(action==="select-all"||action==="clear"){
      state.selected=new Set(action==="select-all"?runtimeEligible(state):[]);
      updateRuntimeEditor();
    }
  }
  document.addEventListener("click",event=>{
    const requestButton=event.target.closest("[data-runtime-request]");
    if(requestButton) void readRuntimeRequest(requestButton.dataset.runtimeRequest);
    const control=event.target.closest("[data-runtime-action]");
    if(control) void runtimeHandleAction(control).catch(runtimeShowError);
    if(event.target.closest("[data-runtime-source]")&&dialog.open) dialog.close();
  });
  document.addEventListener("input",event=>{
    const state=runtimeAuthorizationState,field=event.target;
    if(!state||field.closest?.("#runtime-auth-draft")==null) return;
    if(field.hasAttribute("data-runtime-search-input")){
      state.search=field.value;
      updateRuntimeEditor();
    }
  });
  document.addEventListener("change",event=>{
    const field=event.target,state=runtimeAuthorizationState;
    if(!state) return;
    if(field.matches("[data-runtime-scope]")){
      const url=catalogUrl("runtime-authorization",field.value?{authorization_project:field.value}:{});
      location.assign(url);
      return;
    }
    const form=field.closest("#runtime-auth-draft");
    if(!form) return;
    runtimeStoreDraft(form,state);
    if(["agent_id","role_id","environment_id"].includes(field.name)){
      state.filters=Object.fromEntries(["agent_id","role_id","environment_id"].filter(key=>state.form[key]).map(key=>[key,state.form[key]]));
      state.filterFocus=field.name;
      void runtimeChangeCatalog(state);
      return;
    }
    if(field.dataset.runtimeSelect){
      if(field.checked) state.selected.add(field.dataset.runtimeSelect);
      else state.selected.delete(field.dataset.runtimeSelect);
    } else if(field.dataset.runtimeGroup!=null){
      const eligible=new Set(runtimeEligible(state));
      for(const item of runtimeList(state.catalog.groups[Number(field.dataset.runtimeGroup)]?.actions)){
        if(!eligible.has(item.action_id)) continue;
        if(field.checked) state.selected.add(item.action_id);
        else state.selected.delete(item.action_id);
      }
    } else if(field.matches("[data-runtime-template]")&&field.value){
      const template=runtimeList(state.catalog.templates).find(item=>String(item.template_id??item.id)===field.value);
      const eligible=new Set(runtimeEligible(state));
      state.selected=new Set(runtimeList(template?.action_ids).filter(id=>eligible.has(id)));
    }
    updateRuntimeEditor();
  });
  document.addEventListener("submit",event=>{
    if(event.target.id==="runtime-auth-decision"){
      event.preventDefault();
      void submitRuntimeDecision(event.target,event.submitter?.value);
      return;
    }
    if(event.target.id==="runtime-auth-draft"&&runtimeAuthorizationState){
      event.preventDefault();
      runtimeStoreDraft(event.target,runtimeAuthorizationState);
      void runtimePreview(event.target,runtimeAuthorizationState);
    }
  });
  function masterAttributionView() {
    const target=masterAttributionTarget();
    const state=target && masterAttributionContext?.target.endpoint===target.endpoint ? masterAttributionContext : null;
    const platform=masterPlatformRead();
    const card=(body)=>directoryCard("master-attribution",platform?"全域查阅":"受理与交接","",'<div class="card-body">'+body+'</div>');
    if (platform && target && !masterListForCurrentScope(true)?.available) {
      const access=masterListForCurrentScope(true);
      return card('<p role="status" class="'+(access?.error?"alert alert-warning":"text-secondary")+'">'+
        esc(access?.error??"正在核对全域查阅入口…")+'</p>'+
        (access?.error?btn("重试全域查阅","platform_master_attribution_list"):"")+
        '<a class="ms-2" href="'+masterHash(platform)+'">返回办理目录</a>');
    }
    if (!target) {
      const state=masterListForCurrentScope();
      const items=state?.items??[];
      const rows=items.map(row=>{
        const item=row.attribution;
        return ['<a id="'+masterItemId(row.intake_key,row.ordinal)+'" href="'+masterItemLink(row.intake_key,row.ordinal,platform)+'">'+
          esc(row.objective || ("办理项 "+row.ordinal))+'</a>',
          ...(platform?[esc(item.workspace_id??"—"),esc(item.source_principal_id??"—")]:[]),
          esc(masterFact(masterAttributionStates,item.state)),esc(masterDispatch(item)),
          esc(masterFact(masterClaimStates,item.claim_state)),item.task_id?esc("#"+item.task_id):"—"];
      });
      const summary=!platform && !workspaceId?'<p class="text-secondary" role="status">当前账号没有可查的工作空间。</p>':
        state?.error?'<p class="alert alert-warning" role="status">'+esc(state.error)+'</p>':
        !state || state.busy&&!items.length?'<p class="text-secondary" role="status">'+
        (platform?"正在读取全域可查的办理项…":"正在读取当前工作空间的办理项…")+'</p>':"";
      const directory=state?.available?listing(["办理项",...(platform?["工作空间","原提交主体"]:[]),"受理","派发","领取与承接","实际任务"],rows,
        platform?"没有可供全域查阅的 Master 办理项。":"当前工作空间没有可见的 Master 办理项。","Master 办理项"):"";
      const footer='<div class="cluster mt-3"><span role="status">'+
        (items.length?'已加载 '+items.length+' 项':"")+'</span>'+
        (state?.next?btn("加载更多办理项","platform_master_attribution_more","",false,state.busy):"")+
        btn("刷新办理目录","platform_master_attribution_list","",false,!platform&&!workspaceId || state?.busy)+'</div>';
      const locate=platform?"":'<details class="mt-3"><summary>按收件标识定位</summary>'+
        '<form id="master-attribution-locate" class="control-grid">'+
        '<div><label class="form-label" for="master-intake-key">收件标识</label><input class="form-control" id="master-intake-key" name="intake_key" maxlength="256" required></div>'+
        '<div><label class="form-label" for="master-item-ordinal">办理项编号</label><input class="form-control" id="master-item-ordinal" type="number" name="ordinal" min="1" step="1" required></div>'+
        '<div class="align-self-end"><button class="btn btn-primary" type="submit">打开办理项</button></div></form></details>';
      return card((platform?'<p class="text-secondary">查看各空间的有效办理项。</p>':"")+summary+directory+footer+locate);
    }
    const retry='<div class="cluster"><button class="btn btn-outline-secondary" type="button" data-action="platform_master_attribution_refresh">刷新办理状态</button>'+
      '<a href="'+masterHash(platform)+'">返回办理目录</a></div>';
    if (!state || (!state.item&&!state.error)) return card('<p class="text-secondary" role="status">正在读取办理项…</p>');
    if (!state.item) return card('<p class="alert alert-warning" role="status">'+esc(state.error)+'</p>'+retry);
    const item=state.item;
    const source=item.source;
    const stories=Array.isArray(item.stories)?item.stories:[];
    const hasProposal=Number.isSafeInteger(item.version);
    const taskLink=!platform&&item.task_id&&item.workspace_id?
      '<a href="'+esc(catalogUrl("task",{workspace:item.workspace_id,task:item.task_id}).href)+'">查看任务 #'+esc(item.task_id)+'</a>':"";
    const actions=!platform && item.claim_state!=="reconciliation_required" && Array.isArray(item.allowed_operations)?item.allowed_operations:[];
    const canDo=operation=>actions.includes(operation);
    const form=hasProposal && !state.refreshRequired && (canDo("confirm")||canDo("commit")||canDo("freeze")) ?
      '<form id="master-attribution-actions" class="mt-3">'+
      (canDo("freeze")?'<div class="mb-2"><label class="form-label" for="master-target-environment">目标环境</label>'+
        '<input class="form-control" id="master-target-environment" name="target_environment" maxlength="256" required></div>':"")+
      '<div class="cluster">'+(canDo("confirm")?'<button class="btn btn-primary" type="submit" name="operation" value="confirm" formnovalidate>确认当前归属</button>':"")+
      (canDo("commit")?'<button class="btn btn-primary" type="submit" name="operation" value="commit" formnovalidate>提交归属并给号</button>':"")+
      (canDo("freeze")?'<button class="btn btn-primary" type="submit" name="operation" value="freeze">冻结交接清单</button>':"")+
      '</div></form>':"";
    return card(terms([["受理",masterFact(masterAttributionStates,item.state)],
      ["派发",masterDispatch(item)],["领取与承接",masterFact(masterClaimStates,item.claim_state)],
      ["实际任务",item.task_id?"#"+item.task_id:"尚无编号"],["规划工作",item.work_id?"#"+item.work_id:"尚无规划工作"],
      ["工作空间",item.workspace_id],...(platform?[["原提交主体",item.source_principal_id]]:[]),
      ["项目",hasProposal||platform?(item.project_id??"工作空间直属"):null],["归属版本",item.version],
      ["来源连接",source?.source_instance],["外部项目",source?.external_project],["外部迭代",source?.iteration],
      ["确认依据有效至",item.expires_at?timestamp(item.expires_at):null]])+
      (item.intake_clarification?'<section class="mt-3" aria-label="首次澄清"><h2 class="h4">首次澄清</h2>'+
        terms([["问题",item.intake_clarification.question],["答复",item.intake_clarification.state==="answered"?"已登记":"待原发送人答复"],
          ["原会话通知",masterFact(masterNotificationStates,item.intake_clarification.notification_state)]])+'</section>':"")+
      masterSchedulerView(item.scheduler,item.claim_state)+
      (stories.length?listing(["Story","版本","读取状态"],stories.map(story=>[
        esc(story.id),esc(story.version),esc(masterFact({verified:"已核验",unreadable:"无法读取"},story.read_state))
      ]),"暂无有效 Story。","已登记范围"):"")+
      masterPlanningResult(item.planning_result,state.release)+(platform?"":masterReleaseView(state))+
      '<p id="master-attribution-feedback" role="status"'+(state.error?' class="text-danger"':"")+'>'+esc(state.error??state.receipt??"")+'</p>'+
      '<div class="cluster">'+taskLink+runtimeSourceLinks(item.runtime_authorization_requests)+'</div>'+form+
      (canDo("propose")&&!state.refreshRequired?masterProposalForm(item,stories):"")+retry);
  }
  async function loadMasterAttribution() {
    const target=masterAttributionTarget();
    if (!isSignedIn() || !isMasterAttributionRoute() || !target ||
        (target.platform && accountIdentity?.superadministrator!==true)) return;
    if (target.platform && !masterListForCurrentScope(true)?.available) {
      void loadMasterAttributionList({platform:true});
      return;
    }
    if (masterAttributionContext?.loading && masterAttributionContext.target.endpoint===target.endpoint) return;
    const active={target,actor:accountIdentity?.principal_id,loading:true};
    masterAttributionContext=active;
    display();
    try {
      active.item=await request(target.endpoint);
      if (masterAttributionContext===active) syncMasterListRow(target,active.item);
      await loadMasterRelease(active);
    }
    catch(error) {
      active.error=[403,404].includes(error.status)?"当前账号无法查看此办理项，或办理项已不可用。":"暂时无法读取办理项，请刷新后重试。";
    }
    active.loading=false;
    if (masterAttributionContext===active && isMasterAttributionRoute() &&
        active.actor===accountIdentity?.principal_id && masterAttributionTarget()?.endpoint===target.endpoint) display();
  }
  async function submitMasterAttribution(form,button) {
    const active=masterAttributionContext;
    if (masterPlatformRead() || active?.target.platform || !active?.item || active.busy || active.refreshRequired || !button ||
        active.item.claim_state==="reconciliation_required" ||
        !Array.isArray(active.item.allowed_operations) ||
        !active.item.allowed_operations?.includes(button.value)) return;
    const item=active.item;
    const operation=button.value;
    const values=new FormData(form);
    const read=name=>String(values.get(name)??"").trim();
    const body=operation==="propose"?{operation,kind:read("kind"),project_id:read("project_id")||null,
      project_name:read("project_name")||null,source_instance:read("source_instance"),external_project:read("external_project"),
      iteration:read("iteration"),story_ids:read("story_ids").split(/\r?\n/).map(id=>id.trim()).filter(Boolean)}:
      {operation,expected_version:item.version,expected_digest:item.digest};
    if (operation==="commit" || operation==="freeze") body.expected_scope_version=item.scope_version??null;
    if (operation==="propose" && (!body.story_ids.length || body.story_ids.length>32 ||
        new Set(body.story_ids).size!==body.story_ids.length || body.story_ids.some(id=>id.length>128))) {
      $("#master-attribution-feedback").textContent="请填写 1 到 32 个不重复的 Story 标识，每项不超过 128 个字符。";
      form.elements.story_ids.focus();
      return;
    }
    if (operation==="freeze") {
      body.target_environment=read("target_environment");
      if (!body.target_environment) { form.elements.target_environment.focus(); return; }
    }
    if (operation!=="propose") {
      const key=JSON.stringify([active.target.endpoint,body]);
      if (!masterAttributionKeys.has(key)) masterAttributionKeys.set(key,"workbench-"+crypto.randomUUID());
      if (operation==="confirm") body.message_id=masterAttributionKeys.get(key);
      else body.action_key=masterAttributionKeys.get(key);
    }
    active.busy=true;
    const buttons=[...form.querySelectorAll('button[type="submit"]')];
    for (const action of buttons) submitState(action,true);
    let saved=false;
    try {
      active.item=await request(active.target.endpoint,body);
      if (masterAttributionContext===active) syncMasterListRow(active.target,active.item);
      await loadMasterRelease(active);
      active.error=null;
      active.receipt=({propose:"已保存归属建议，待有权人员确认。",confirm:"已登记本次归属确认。",
        commit:"已读取本次归属和任务回执。",freeze:"已读取本次交接回执。"})[operation];
      saved=true;
    } catch(error) {
      active.refreshRequired=[403,404,409].includes(error.status);
      active.error=active.refreshRequired?"办理条件已变化或当前权限不足。刷新后查看仍可办理的操作。":"未取得提交结果。可用同一内容重试，或刷新核对处理状态。";
    } finally {
      active.busy=false;
      if (masterAttributionContext!==active || route()!=="master-attribution" ||
          masterAttributionTarget()?.endpoint!==active.target.endpoint) return;
      if (saved || active.refreshRequired) {
        display();
        $("#master-attribution-feedback")?.setAttribute("tabindex","-1");
        $("#master-attribution-feedback")?.focus({preventScroll:true});
      } else {
        $("#master-attribution-feedback").textContent=active.error;
        for (const action of buttons) submitState(action,false);
      }
    }
  }
  async function submitMasterRelease(form,button) {
    const state=masterAttributionContext;
    if (masterPlatformRead() || state?.target.platform) return;
    const endpoint=masterReleaseEndpoint(state?.item);
    const release=state?.release;
    if (!endpoint || !release || !button || state.busy || state.refreshRequired) return;
    const operation=button.value;
    let body;
    if (operation==="prepare" && release.state==="awaiting_target" && release.can_prepare===true) {
      const assets=[masterRefundFixture.asset];
      const encoded=new TextEncoder().encode(JSON.stringify(assets));
      const digest=[...new Uint8Array(await crypto.subtle.digest("SHA-256",encoded))]
        .map(value=>value.toString(16).padStart(2,"0")).join("");
      body={operation,proposal_digest:release.proposal_digest,target_build:masterRefundFixture.build,manifest:{assets,digest}};
    } else if (operation==="release" && release.state==="prepared" && release.can_release===true) {
      const note=String(new FormData(form).get("note")??"").trim();
      if (!note) { form.elements.note.focus(); return; }
      body={operation,release_digest:release.release_digest,note};
    }
    if (!body || state.busy || masterAttributionContext!==state || state.release!==release) return;
    state.busy=true;
    submitState(button,true);
    try {
      await request(endpoint,body);
      await loadMasterRelease(state);
    } catch(error) {
      state.refreshRequired=true;
      state.releaseError=[403,404,409].includes(error.status)?
        "放行权限或依据已变化，请刷新当前状态。":"未取得放行操作回执，请刷新核对当前状态。";
    } finally {
      state.busy=false;
      if (masterAttributionContext===state && route()==="master-attribution" &&
          masterAttributionTarget()?.endpoint===state.target.endpoint) {
        display();
        const status=region.querySelector(".master-release h2");
        status?.setAttribute("tabindex","-1");
        status?.focus({preventScroll:true});
      }
    }
  }

  async function refreshOverview(after = 0) {
    if (!isSignedIn()) { display(); return; }
    const ticket = ++generation;
    const requestedWorkspace=workspaceId;
    const requestedPage=route();
    const query = new URLSearchParams({after});
    if (engineeringMode && anchorId()) query.set("task_id", anchorId());
    if (workspaceId && !engineeringMode) query.set("workspace_id",workspaceId);
    if (!engineeringMode && route()==="tasks") query.set("limit","20");
    const search=taskSearch();
    const taskOrder=activeTaskCreatedSort();
    if (taskOrder) {
      query.set("task_order",taskOrder);
      if (after) {
        const cursor=overview?.tasks.at(-1);
        if (cursor?.id!==after || cursor.created_at==null || overviewTaskCreatedSort!==taskOrder) return;
        query.set("after_created_at",cursor.created_at);
      }
    }
    if (search && workspaceId) query.set("q",search);
    const unmapped=route()==="unmapped";
    if (unmapped) query.set("unmapped","true");
    const keepRoleScope=!engineeringMode && roleHelpLink() && Boolean(workspaceId);
    let next;
    try {
      next=await request("/v1/workbench/overview?" + query);
    } catch(error) {
      if (!keepRoleScope || ![403,404].includes(error.status)) throw error;
      query.delete("workspace_id");
      query.delete("q");
      next=await request("/v1/workbench/overview?" + query);
    }
    if (ticket!==generation || requestedWorkspace!==workspaceId || search!==taskSearch() || taskOrder!==activeTaskCreatedSort() ||
        unmapped!==(route()==="unmapped") || (after && requestedPage!==route())) return;
    if (!engineeringMode && !keepRoleScope && next.workspaces?.length &&
        (!workspaceId || !next.workspaces.some(item=>item.id===workspaceId))) {
      const invalidProjectScope=projectPages.includes(route());
      const unavailableWorkspace=Boolean(workspaceId);
      workspaceId=next.workspaces[0].id;
      clearConversations();
      const url=new URL(location.href);
      url.searchParams.set("workspace",workspaceId);
      if (unavailableWorkspace) {
        url.searchParams.delete("project_q");
        url.searchParams.delete("q");
        clearTaskListContext(url);
      }
      if (invalidProjectScope) {
        url.searchParams.delete("project");
        url.hash="iterations";
        notice("当前账号无法打开该项目。");
      }
      history.replaceState(null,"",url);
      return refreshOverview();
    }
    if (after && overview && overviewSearch===search && overviewTaskCreatedSort===taskOrder) next.tasks = [...overview.tasks,...next.tasks];
    overview = next;
    overviewUnmapped = unmapped;
    overviewSearch = search;
    overviewTaskCreatedSort = taskOrder;
    if (engineeringMode && !selectedProject()) projectKey = next.projects[0] ? selectKey(next.projects[0]) : null;
    display();
    if (!engineeringMode) {
      void loadMasterAttributionList({platform:false});
      if (accountIdentity?.superadministrator===true) void loadMasterAttributionList({platform:true});
    }
    if (route() === (engineeringMode?"iterations":"project")) await loadProject();
    if(!engineeringMode&&(route()==="assets"||knowledgeRunnerRoute())) void loadKnowledgeView();
    if (!engineeringMode && projectsFeature(route())) void loadProjectsFeature();
    if (!engineeringMode && route()==="workspaces") await loadSummary();
    if (!engineeringMode && route()==="tasks") {
      if (pendingIntakeWorkspace!==workspaceId) { pendingIntakeCases=null; pendingIntakeWorkspace=workspaceId; }
      if (tasksSubTab==="pending") void loadPendingIntakeCases();
    }
  }

  async function loadPendingIntakeCases(after=0) {
    if (!isSignedIn() || !workspaceId || engineeringMode) return;
    const space=workspaceId;
    pendingIntakeLoading=true; pendingIntakeError="";
    display();
    try {
      const q=new URLSearchParams({workspace_id:space,view:"pending_intake",limit:"20",order:"desc"});
      if (after) q.set("after",String(after));
      const res=await request("/v1/workbench/master-cases?"+q);
      if (workspaceId!==space) return;
      if (after && pendingIntakeCases?.items) {
        res.items=[...pendingIntakeCases.items,...(res.items||[])];
      }
      pendingIntakeCases=res; pendingIntakeWorkspace=space;
    } catch (error) {
      if (workspaceId!==space) return;
      pendingIntakeError=error.status===403?"当前账号无权查看待补齐受理单。":"待补齐受理单读取失败，请重试。";
    } finally {
      if (workspaceId===space) { pendingIntakeLoading=false; display(); }
    }
  }

  let conversationRequest=0;
  const conversationFilterKeys=["q","workspace","task_id","case_id","from","to","direction","content_state","business_state","transmission"];
  const emptyConversationFilters=()=>({q:"",workspace:workspaceId,task_id:"",case_id:"",from:"",to:"",direction:"",
    content_state:"",business_state:"",transmission:""});
  const conversationFilters=values=>Object.fromEntries(conversationFilterKeys.map(key=>[key,values[key]]));
  const initialConversationList=()=>({ownerWorkspace:workspaceId,...emptyConversationFilters(),cursors:[null],
    result:null,failed:false,loading:false});
  const conversationLocalTime=value=>value?Math.floor(new Date(value).getTime()/1000):null;
  const isUuidLike=value=>/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
  const conversationTaskNumber=value=>value==="" ||
    /^(?:TSK-)?#?[0-9]{1,19}$/i.test(value) || isUuidLike(value);
  const conversationCaseNumber=value=>value==="" ||
    /^(?:REQ-)?#?[0-9]{1,19}$/i.test(value) || isUuidLike(value);
  const conversationTaskReturnKey="specus-conversation-task-target";

  function conversationTaskReturn() {
    const search=new URLSearchParams(location.search);
    if(!search.has("conversation_back")) return "";
    const workspace=search.get("conversation_back");
    const url=catalogUrl("conversations",workspace?{workspace}:{});
    return '<a class="btn btn-outline-secondary" data-conversation-task-back href="'+esc(url.href)+'">返回会话记录</a>';
  }

  region.addEventListener("click",event=>{
    const link=event.target.closest("[data-conversation-task],[data-conversation-task-back]");
    if(!link || event.button!==0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    if(link.hasAttribute("data-conversation-task")){
      if(route()!=="conversations" || conversationList.ownerWorkspace!==workspaceId) return;
      history.replaceState({...history.state,conversationReturn:{actor:accountIdentity?.principal_id,
        ownerWorkspace:workspaceId,filters:conversationFilters(conversationList),cursors:conversationList.cursors,
        focusId:link.id}},"");
      sessionStorage.setItem(conversationTaskReturnKey,link.href);
    }else if(sessionStorage.getItem(conversationTaskReturnKey)===location.href && history.length>1){
      event.preventDefault();
      sessionStorage.removeItem(conversationTaskReturnKey);
      history.back();
    }
  });

  function takeConversationReturn() {
    const snapshot=history.state?.conversationReturn;
    if(!snapshot) return null;
    history.replaceState({...history.state,conversationReturn:null},"");
    sessionStorage.removeItem(conversationTaskReturnKey);
    if(snapshot.actor!==accountIdentity?.principal_id || snapshot.ownerWorkspace!==workspaceId) return null;
    return snapshot;
  }
  let conversationList=initialConversationList();

  function clearConversations() {
    conversationRequest++;
    conversationList=initialConversationList();
  }

  function restoreConversationHistoryScope() {
    if (route()!=="conversations") return false;
    const next=new URLSearchParams(location.search).get("workspace");
    if (next===workspaceId) return false;
    workspaceId=next;
    resetWorkspaceViews();
    overview=null;
    display();
    if (isSignedIn()) void refreshOverview().then(()=>loadConversations()).catch(error=>notice(error.message));
    return true;
  }

  async function loadConversations(filters,focusId) {
    if (!isSignedIn() || route()!=="conversations") return;
    const ownerWorkspace=workspaceId;
    const current=conversationList.ownerWorkspace===ownerWorkspace?conversationList:initialConversationList();
    const returning=filters?null:takeConversationReturn();
    const selection=filters??(returning?{...returning.filters,cursors:returning.cursors}:current);
    const chosen=conversationFilters(selection);
    const {q,workspace,from,to}=chosen;
    const {cursors}=selection;
    focusId??=returning?.focusId;
    if (workspace===null) { clearConversations(); display(); return; }
    const ticket=++conversationRequest;
    const requestIsCurrent=()=>ticket===conversationRequest && ownerWorkspace===workspaceId && route()==="conversations" && isSignedIn();
    conversationList={ownerWorkspace,...chosen,cursors,result:null,failed:false,loading:true};
    display();
    const query=new URLSearchParams({limit:"20"});
    if(q) query.set("q",q);
    if(workspace) query.set("workspace_id",workspace);
    for(const key of ["task_id","case_id","direction","content_state","business_state","transmission"]) {
      if(chosen[key]) query.set(key,chosen[key]);
    }
    if(from) query.set("from",conversationLocalTime(from));
    if(to) query.set("to",conversationLocalTime(to));
    if(cursors.at(-1)) query.set("cursor",cursors.at(-1));
    let result;
    try {
      result=await request("/v1/workbench/conversation-messages?"+query);
    } catch (error) {
      if (!requestIsCurrent()) return;
      if(error.status===400 && cursors.at(-1)) return loadConversations({...chosen,cursors:[null]},focusId);
      conversationList={...conversationList,loading:false,failed:true};
      display();
      if (focusId) $("#conversation-refresh")?.focus();
      return;
    }
    if (!requestIsCurrent()) return;
    const scopes=result.workspaces || [];
    if (overview) overview.conversation_workspaces=scopes;
    conversationList={...conversationList,result,loading:false};
    display();
    if (focusId) {
      const control=document.getElementById(focusId);
      if (control && !control.disabled) control.focus();
      else $("#conversation-results")?.focus();
    }
  }

  function conversationDirectory() {
    const view=conversationList.ownerWorkspace===workspaceId?conversationList:initialConversationList();
    const {q,workspace,cursors,result,loading,failed}=view;
    const scopes=result?.workspaces || overview?.conversation_workspaces || [];
    const scopeUnavailable=workspace && !scopes.some(space=>space.id===workspace);
    const unavailable=workspace===null?'<option value="__no_scope" selected disabled>请选择工作空间</option>':
      scopeUnavailable?'<option value="'+esc(workspace)+'" selected disabled>所选空间暂不可用</option>':"";
    const options=scopes.map(space=>'<option value="'+esc(space.id)+'"'+
      (space.id===workspace?' selected':'')+'>'+esc(space.name)+'</option>').join("");
    const denied=result && !scopes.length;
    const rows=(result?.items || []).map(message=>{
      const conversation=message.conversation;
      const secondary=value=>'<span class="conversation-secondary">'+esc(value)+'</span>';
      const body=({recalled:"消息已撤回",purged:"正文已清理"})[message.content_state] ||
        (message.body===null?"正文未取得":message.body);
      const business=({accepted:"业务已受理",not_accepted:"业务未受理",pending:"待办理",reply:"业务回复"})[message.state];
      const transmission=message.transmission_label||(message.transmission==="pending"?"待发送":null);
      const time=timestamp(message.recorded_at);
      const senderSource=({
        workbench_name:"工作台名",channel_nickname:"渠道昵称",registered_robot:"登记机器人"
      })[message.sender_name_source];
      return [
        '<strong>'+esc(conversation.name || "未确认")+'</strong>'+secondary(conversation.source_id || "—")+
          secondary(({direct:"单聊",group:"群聊"})[conversation.kind] || "未确认"),
        esc(conversation.channel==="dingtalk"?"钉钉":conversation.channel || "未确认"),
        senderSource && message.sender ? esc(message.sender)+secondary(senderSource) : "未确认",
        esc(message.recipient || "未确认"),
        esc(message.project || "—")+secondary(message.workspace)+
          (message.case_display_code?secondary("受理 "+message.case_display_code+(message.phase==="pre_task"?" · 建单前":"")):"")+
          (Number.isSafeInteger(message.task_id) && message.task_id>0?
          '<span class="conversation-secondary"><a id="conversation-task-'+message.id+'" data-conversation-task href="'+
          esc(catalogUrl("task",{workspace:message.workspace_id,task:message.task_id,conversation_back:workspaceId??""}).href)+
          '">'+esc(message.task_display_code||("任务 #"+message.task_id))+'</a></span>':""),
        '<span class="conversation-body">'+esc(body)+'</span>'+runtimeSourceLinks(message.runtime_authorization_requests)+
          secondary([message.direction==="inbound"?"入站":"出站",business,transmission,({usage_sent:"格式提示已由渠道接收，未修改办件",usage_restricted:"权限已变更，未发格式提示",usage_unverified:"未核实原发送身份或会话，未发格式提示",destination_not_registered:"回执未发送，未登记原会话回复地址",destination_unavailable:"回执未发送，未收到可用回复地址"})[message.reply_issue]].filter(Boolean).join(" · ")),
        esc(time || "—")
      ];
    });
    const field=(key,title,html)=>'<div class="conversation-field"><label class="form-label" for="conversation-'+key+'">'+title+'</label>'+html+'</div>';
    const choose=(key,title,labels)=>field(key,title,'<select class="form-select" id="conversation-'+key+'" name="'+key+'">'+
      Object.entries({"":"不限",...labels}).map(([value,label])=>'<option value="'+value+'"'+
        (view[key]===value?' selected':'')+'>'+label+'</option>').join("")+'</select>');
    const dateField=(key,label)=>field(key,label,'<input class="form-control" id="conversation-'+key+'" name="'+key+
      '" type="datetime-local" step="1" value="'+esc(view[key])+'">');
    const filter='<form id="conversation-filter" class="conversation-filter conversation-search-expanded" role="search">'+
      '<div class="conversation-query-field"><label class="form-label" for="conversation-query">搜索消息</label>'+
      '<input class="form-control" id="conversation-query" name="q" type="search" maxlength="170" value="'+esc(q)+
      '" placeholder="会话、收发方、项目或正文"></div>'+
      '<div><label class="form-label" for="conversation-workspace">工作空间</label>'+
      '<select class="form-select" id="conversation-workspace" name="workspace"><option value=""'+
      (workspace===""?' selected':'')+'>全部获准工作空间</option>'+
      unavailable+options+'</select></div>'+
      field("task_id","任务号",'<input class="form-control" id="conversation-task_id" name="task_id" maxlength="40"'+
        ' placeholder="例如 TSK-0012、12 或 UUID" value="'+esc(view.task_id)+'">')+
      field("case_id","受理号",'<input class="form-control" id="conversation-case_id" name="case_id" maxlength="40"'+
        ' placeholder="例如 REQ-0005 或 UUID" value="'+esc(view.case_id||"")+'">')+
      dateField("from","记录开始时间")+dateField("to","记录结束时间")+
      choose("direction","方向",{inbound:"入站",outbound:"出站"})+
      choose("content_state","正文状态",{available:"已留存",unavailable:"正文不可用",recalled:"已撤回",purged:"已清理"})+
      choose("business_state","业务状态",{accepted:"已受理",not_accepted:"未受理",pending:"待办理",reply:"业务回复"})+
      choose("transmission","发送状态",{pending:"待发送",dispatching:"发送中",unknown:"待查证",
        channel_accepted:"渠道已受理",retryable:"可重试",failed:"发送失败"})+
      '<div class="conversation-filter-actions"><button class="btn btn-primary" type="submit" id="conversation-search" value="search">搜索</button>'+
      '<button class="btn btn-outline-secondary" type="submit" id="conversation-clear" value="clear">清除</button>'+
      '<button class="btn btn-outline-secondary" type="submit" id="conversation-refresh" value="refresh">'+(failed?"重试":"刷新")+'</button></div>'+
      '<p id="conversation-filter-error" role="alert" class="text-danger conversation-filter-error" hidden></p></form>';
    const results=failed?'<p class="alert alert-danger" role="alert">消息读取失败，请重试。</p>':
      workspace===null && overview?'<p class="text-secondary" role="status">请选择要查看的工作空间。</p>':
      loading || !result?'<p class="text-secondary" role="status">正在读取会话记录…</p>':
      denied?'<p class="alert alert-warning" role="status">当前账号没有会话记录读取权限。</p>':
      listing(["会话","渠道","发送方","接收方","项目","消息内容","记录时间"],rows,"没有符合条件的消息","会话消息表，可横向滚动");
    const footer=result && !denied ? '<div class="conversation-footer"><span role="status">共 '+esc(result.total)+' 条 · 第 '+
      cursors.length+' 页</span><div class="btn-list">'+
      '<button class="btn" type="submit" form="conversation-filter" id="conversation-previous" value="previous"'+
      (cursors.length<2?' disabled':'')+'>上一页</button>'+
      '<button class="btn" type="submit" form="conversation-filter" id="conversation-next" value="next"'+
      (!result.next?' disabled':'')+'>下一页</button></div></div>':"";
    return '<section class="card conversation-directory workbench-design-table"><div class="card-body">'+filter+
      '<div id="conversation-results" tabindex="-1">'+results+'</div>'+footer+'</div></section>';
  }

  const needIdentity = () => panel("访问工作空间",empty(engineeringMode ?
    "输入已登记的访问凭据，再打开工作空间。" : "正在读取当前账号获准访问的工作空间。"));
  const needTask = () => panel("任务上下文",empty("打开一个获准的任务，查看该任务的记录和可办理操作。"));
  const metrics = labels => '<div class="platform-metrics">' + labels.map(([title,value]) =>
    '<div class="card"><div class="card-body"><span class="secondary">' + esc(title) + '</span><strong>' + esc(value) + '</strong></div></div>').join("") + '</div>';
  const grid = (a,b) => '<div class="platform-grid">' + a + b + '</div>';
  const panelAccent = (title,html) => panel(title,html).replace('class="card"','class="card platform-accent"');
  const leaderStage=t=>({leader_wait:"等待分派",leader_claimed:"已领取，待承接",leader_accepted:"已承接规划",leader_planned:"已提交计划，尚未派发 Worker",worker_issued:"已派发 Worker",worker_running:"Worker 执行中",browser_login:"Worker 已访问目标，需登录，测试未完成",browser_partial:"Worker 已提交部分观测，测试未完成",browser_failed:"Worker 浏览器未完成观测",worker_submitted:"Worker 已提交结果"})[t.leader_phase]||"";
  function taskState(task) {
    if(task.task_control?.resume_pending)return "resume_pending";
    if(task.task_control?.state && task.task_control.state!=="active")return task.task_control.state;
    if (task.lifecycle) return task.lifecycle;
    if (task.status !== "submitted") return task.status;
    return { "test-auditor":"audit_submitted", "test-leader":"plan_submitted", "test-asset":"asset_submitted",
      "test-repeator":"repeat_submitted" }[task.role_id] || "execution_submitted";
  }
  function taskGroups(tasks) {
    if (!tasks.length) return '<p class="text-secondary">当前范围没有可见任务。</p>';
    const waiting = new Set(["received","ready"]);
    const finished = new Set(["archived","done","audit_recorded","case_completed","cancelled","closed","completed"]);
    const isStart = task => task.effective_status ? task.effective_status==="pending_dispatch" : waiting.has(taskState(task));
    const isDone = task => task.effective_status ? ["completed","cancelled","closed"].includes(task.effective_status) : finished.has(taskState(task));
    const groups = [
      ["待开始",isStart],
      ["进行中",task=>!isStart(task) && !isDone(task)],
      ["已结束",isDone]
    ];
    return groups.map(([title,select])=>{
      const rows = tasks.filter(select);
      if (!rows.length) return "";
      return taskTable(rows,title);
    }).join("");
  }

  function taskDisplayTitle(value) {
    const original=typeof value==="string"?value.trim():"";
    const envelope=original.match(/^synthetic-master\s+synthetic-leader-plan\s+(\{[\s\S]*\})$/);
    if(!envelope) return original;
    try {
      const goal=JSON.parse(envelope[1]).goal;
      if(typeof goal!=="string"||!goal.trim()) return original;
      const narrative=goal.replace(/^\[MAE2E-[A-Z0-9-]+\]\s*/,"").trim();
      return narrative.split(/[。！？!?]/,1)[0].trim()||narrative||original;
    } catch {return original;}
  }
  function projectAgentAssignee(task) {
    const human=typeof task.assignee==="string"?task.assignee:task.assignee?.name;
    if(human) return human;
    const assignment=task.agent_assignment;
    if(assignment?.state==="named"&&assignment.name) return assignment.name;
    if(assignment?.state==="assigned_name_missing") return "已分派 · 名称未记录";
    if(assignment?.state==="unassigned") return "未分派";
    return "分派状态未记录";
  }
  const projectTaskAgentType=role=>role?projectAgentLabel(role):"类型未记录";
  function listControls(task) {
    const allowed=task.task_control?.allowed_actions||[];
    return ["pause","resume","cancel"].filter(k=>allowed.includes(k)).map(k=>
      '<button type="button" class="btn btn-sm '+(k==="cancel"?"btn-outline-danger":"btn-outline-secondary")+'" data-action="platform_task_lifecycle" data-value="'+esc(task.id)+':'+k+'">'+({pause:"暂停",resume:"恢复",cancel:"取消"})[k]+'</button>').join("");
  }
  function taskListing(tasks, title, emptyMessage,projectTasks=false,showCreation=false) {
    const headers=["任务（名称和编号）","负责人",projectTasks?"智能体类型":"执行角色","状态",...(showCreation?["创建时间"]:[]),"操作"];
    const sort=activeTaskCreatedSort();
    const creationHeader=head=>head==="创建时间" ?
      '<th scope="col" aria-sort="'+(sort==="created_asc"?"ascending":sort==="created_desc"?"descending":"none")+
      '"><button type="button" class="task-created-sort" data-action="platform_sort_task_created" aria-label="按创建时间'+
      (sort==="created_desc"?"升序":"降序")+'排序">创建时间 <span aria-hidden="true">'+
      (sort==="created_asc"?"↑":sort==="created_desc"?"↓":"↕")+'</span></button></th>' : null;
    const rows=tasks.map(task=>{
          const displayTitle=task.title||taskDisplayTitle(task.objective);
          const displayCode=task.display_code||("#"+task.id);
          const originCaseTag=task.origin_case?.display_code?' · 来源 '+task.origin_case.display_code:"";
          const copyBtn=task.public_id?' <button type="button" class="btn btn-link btn-sm p-0 align-baseline" data-action="platform_copy_uuid" data-value="'+esc(task.public_id)+'" title="复制完整任务 UUID">复制UUID</button>':"";
          const ownerLabel=task.owner?.label||(projectTasks?projectAgentAssignee(task):(task.assignee||"待分派"));
          const effTone={completed:"bg-success-lt",waiting:"bg-warning-lt",in_progress:"bg-info-lt",
            pausing:"bg-warning-lt",cancelling:"bg-danger-lt",suspended:"bg-secondary-lt",
            cancelled:"bg-secondary-lt",closed:"bg-secondary-lt",pending_dispatch:"bg-secondary-lt"};
          const qualityBadgeMap={passed:'<span class="badge bg-success-lt ms-1">通过</span>',
            failed:'<span class="badge bg-danger-lt ms-1">未通过</span>',
            unverified:'<span class="badge bg-warning-lt ms-1">待核实</span>'};
          const statusBadge=task.effective_status_label
            ?'<span class="badge '+(effTone[task.effective_status]||"bg-secondary-lt")+'">'+esc(task.effective_status_label)+'</span>'+(qualityBadgeMap[task.quality_verdict]||"")
            :status(taskState(task));
          const progressAct=task.progress_activity;
          const progressHint=(!task.action_badge?.label && progressAct && ["in_progress","pending_dispatch"].includes(task.effective_status))
            ? (progressAct.stalled
                ? '<div class="small text-danger mt-1" title="无活跃执行租约且长时间无新进展">疑似停滞 · 已无进展 '+esc(todoElapsed(progressAct.last_activity_at, Math.floor(Date.now()/1000)))+'（'+esc(progressAct.stage_label||"无进展")+'）</div>'
                : '<div class="small text-secondary mt-1">'+esc(progressAct.stage_label||"推进中")+(progressAct.last_activity_at?' · 最近进展 '+esc(todoElapsed(progressAct.last_activity_at, Math.floor(Date.now()/1000)))+'前':"")+'</div>')
            : "";
          const actionBadge=task.action_badge?.label
            ?'<div class="small text-warning mt-1">'+esc(task.action_badge.label)+'</div>'
            :(progressHint||(leaderStage(task)?'<div class="small text-secondary">'+esc(leaderStage(task))+'</div>':""));
          return [
          '<strong class="task-row-title">'+esc(displayTitle)+'</strong>'+
            (task.summary?'<div class="small text-secondary text-truncate" style="max-width:34rem">'+esc(task.summary)+'</div>':"")+
            '<div class="task-meta">'+esc(displayCode)+copyBtn+esc(originCaseTag)+' · '+esc(task.attribution_pending?"归属待映射"+(task.legacy_project_id?" · 原项目 "+task.legacy_project_id:""):
              task.project_id || (task.workspace_id?"直属 · "+task.workspace_id:""))+'</div>',
          esc(ownerLabel),
          esc(projectTasks?projectTaskAgentType(task.role_id):executionRoles[task.role_id]||task.role_id),statusBadge+actionBadge,
          ...(showCreation?[esc(timestamp(task.created_at) ?? "未记录")]:[]),
          route()==="tasks"?'<div class="task-row-actions"><button type="button" class="btn btn-sm btn-outline-secondary" aria-label="查看任务 '+esc(displayCode)+
            '" data-action="platform_task" data-value="'+esc(task.id)+'">详情</button>'+listControls(task)+'</div>':rowLink(task.id,"查看任务 "+displayCode)
        ];});
    return '<div class="workbench-responsive-tasks">'+(rows.length?table(headers,rows,title,showCreation?creationHeader:undefined):empty(emptyMessage))+'</div>';
  }

  function taskTable(tasks, heading,projectTasks=false) {
    return '<section class="card task-group"><header class="card-header"><h2 class="card-title">'+
      esc(heading)+'</h2></header>'+taskListing(tasks,heading+"任务","当前范围没有可见任务。",projectTasks)+'</section>';
  }

  const more = () => overview?.next_after ? btn("加载更多任务","platform_more",overview.next_after) : "";
  function unmappedTasks() {
    const guidance='<p class="workbench-scope-note">这些任务保留原编号和原项目。确认旧项目与目标工作空间的对应依据后，再办理归属映射。</p>';
    return '<div class="stack workbench-unmapped-directory">'+panel("旧任务归属",guidance+
      (overviewUnmapped?taskTable(overview.tasks,null,"当前没有待映射任务。")+more():empty("正在读取待映射任务…")))+'</div>';
  }

  function workspaces() {
    if (!overview || overviewSearch) return needIdentity();
    const tasks = overview.tasks;
    const todos = tasks.filter(item => item.todo_label || item.question || item.review_id || item.todo === "group_acceptance");
    return (todos.length ? panelAccent("由我处理",table(["事项","任务"],todos.map(task=>
      [esc(task.todo_label || task.question || "待验收"),rowLink(task.id,task.objective)]))) :
      '<div class="workspace-empty"><strong>由我处理</strong> <span class="text-secondary">当前已加载任务中暂无待办</span></div>')+
      (overview.projects.length ? panel("可见项目",table(["项目","类型","已加载任务"],overview.projects.map(project=>[
        btn(project.name || project.id,"platform_project",selectKey(project)),esc(label(project.type)),
        esc(tasks.filter(task=>task.project_id===project.id && (task.workspace_id||null)===(project.workspace_id||null)).length)
      ]))) : "")+taskList();
  }

  function clearSummary() {
    summary=null; summaryDay=null; summaryIssue=""; dayIssue="";
    summaryGeneration++; dayGeneration++;
  }

  const summaryDayParam="summary_day";
  const validSummaryDay=value=>/^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(value||"");
  async function loadSummary() {
    if (!workspaceId || !isSignedIn() || route()!=="workspaces") return;
    const ticket=++summaryGeneration, workspace=workspaceId;
    try {
      const view=await request("/v1/workbench/summary?"+new URLSearchParams({workspace_id:workspace}));
      if (ticket!==summaryGeneration || route()!=="workspaces") return;
      summary=view; summaryIssue="";
    } catch (error) {
      if (ticket!==summaryGeneration || route()!=="workspaces") return;
      summary=null; summaryIssue=error.status===404?"当前工作空间不可查看。":"工作概览读取失败。";
    }
    display();
    const params=new URLSearchParams(location.search), day=params.get(summaryDayParam);
    if (summary && validSummaryDay(day) && (!summaryDay || summaryDay.day!==day)) {
      await loadSummaryDay(day,0,params.get("summary_focus"),Number(params.get("summary_rows"))||0);
    }
    const todo=params.get("todo_focus");
    if (summary && validSummaryTask(todo)) {
      const link=region.querySelector('[data-summary-todo="'+todo+'"]');
      (link || $("#summary-todos-title"))?.focus();
      const current=new URL(location.href);
      current.searchParams.delete("todo_focus");
      history.replaceState(history.state,"",current);
    }
  }

  async function loadSummaryDay(day, after=0, focusAttempt=null, previousRows=0) {
    if(!workspaceId || !validSummaryDay(day)) return;
    const ticket=++dayGeneration;
    try {
      const url="/v1/workbench/summary?", workspace=workspaceId;
      const view=await request(url+new URLSearchParams({workspace_id:workspace,day,after}));
      if (ticket!==dayGeneration || route()!=="workspaces" || workspaceId!==workspace) return;
      while (!after && focusAttempt && view.next_after && view.rows.length<Math.min(previousRows,1000) &&
        !view.rows.some(row=>String(row.id)===focusAttempt)) {
        const page=await request(url+new URLSearchParams({workspace_id:workspace,day,after:view.next_after}));
        if (ticket!==dayGeneration || route()!=="workspaces" || workspaceId!==workspace) return;
        view.rows.push(...page.rows);
        view.next_after=page.next_after;
      }
      if (after && summaryDay?.day===day) view.rows=[...summaryDay.rows,...view.rows];
      summaryDay=view; dayIssue="";
    } catch {
      if (ticket!==dayGeneration || route()!=="workspaces") return;
      summaryDay={day}; dayIssue="当日执行记录读取失败。";
    }
    display();
    const focus=[...region.querySelectorAll("[data-summary-attempt]")].find(link=>link.dataset.summaryAttempt===focusAttempt);
    (focus||$("#summary-day-title"))?.focus();
    if (focusAttempt) {
      const locationUrl=new URL(location.href);
      locationUrl.searchParams.delete("summary_focus");
      locationUrl.searchParams.delete("summary_rows");
      history.replaceState(history.state,"",locationUrl);
    }
  }

  const summaryLink = (href, name) => '<a href="'+esc(href)+'">'+esc(name)+'</a>';
  const summaryTask = row => summaryLink(catalogUrl("task",{task:row.task_id??row.id}),row.objective);
  function summaryAttemptLink(row,day,rows) {
    const url=catalogUrl("task",{task:row.task_id,attempt:row.id,summary_day:day,summary_rows:rows});
    return '<a data-summary-attempt="'+esc(row.id)+'" href="'+esc(url.href)+'" aria-label="'+
      esc("查看尝试 #"+row.id+" · "+row.objective)+'">'+esc(row.objective)+'</a>';
  }
  function summaryReturn() {
    const params=new URLSearchParams(location.search), day=params.get(summaryDayParam), attempt=params.get("attempt");
    if(!validSummaryDay(day) || !/^[1-9][0-9]*$/.test(attempt||"")) return null;
    return catalogUrl("workspaces",{summary_day:day,summary_focus:attempt,summary_rows:params.get("summary_rows")||"0"});
  }
  const validSummaryTask=value=>/^[1-9][0-9]*$/.test(value||"");
  function summaryTodoReturn(task) {
    const params=new URLSearchParams(location.search), origin=params.get("summary_todo");
    if (!validSummaryTask(origin) || origin!==String(task.id)) return null;
    const day=params.get(summaryDayParam);
    return catalogUrl("workspaces",{todo_focus:origin,...(validSummaryDay(day)?{summary_day:day}:{})});
  }
  const todoReason = {login_required:"等待登录测试环境",assist_interrupted:"登录协助已中断，待恢复办理",
    assist_material:"等待补充测试材料",assist_decision:"等待业务范围或策略裁决",
    stalled_in_progress:"进行中长时间无进展，疑似停滞",stalled_draining_exit:"退出待确认卡滞，待核销离线节点",
    leader_slot_starvation:"占槽等待协助且阻塞后续排队任务",repeated_no_progress:"连续无进展收尾，待介入裁决",
    missing_target:"等待确认测试目标或构建",missing_expectation:"等待明确预期",conflicting_basis:"测试依据存在冲突",
    policy_decision:"等待策略裁决",audit_returned:"独立审核要求返工",acceptance_returned:"验收退回，待补充材料",
    awaiting_acceptance:"审核通过，待验收",review_pending:"执行已提交，待独立审核",needs_clarification:"测试需求尚有问题待澄清",
  };
  const todoRole={leader:"测试负责人",auditor:"审核人",acceptor:"验收人",worker:"执行人",requester:"需求发起人"};
  const todoNext={login_required:"前往任务详情办理登录协助（提供账号或本机手动登录）以恢复执行",
    assist_interrupted:"前往任务详情继续办理已中断的登录协助",
    assist_material:"前往任务详情补充所需材料并继续",
    assist_decision:"前往任务详情确认范围或裁决意见",
    stalled_in_progress:"前往任务详情检查卡滞阶段、暂停释放槽位或查看告警",
    stalled_draining_exit:"前往任务详情确认原节点已下线并核销占位",
    leader_slot_starvation:"办理协助或暂停当前任务以释放执行机槽位",
    repeated_no_progress:"前往任务详情办理协助或调整测试范围",
    waiting_plan_item:"核对依据并准备放行",rework_requested:"核对退回意见并补证",awaiting_acceptance:"核对报告并办理验收",
    review_pending:"核对执行证据并提交审核",needs_clarification:"查看问题并补充信息",
  };
  function todoElapsed(since,now) {
    if (!Number.isFinite(since) || !Number.isFinite(now) || since<=0 || since>now) return "未知";
    const minutes=Math.floor((now-since)/60),hours=Math.floor(minutes/60),days=Math.floor(hours/24);
    if (days) return days+" 天 "+hours%24+" 小时";
    if (hours) return hours+" 小时 "+minutes%60+" 分钟";
    return minutes?minutes+" 分钟":"不到 1 分钟";
  }
  function summaryTodoUrl(row) {
    const day=new URLSearchParams(location.search).get(summaryDayParam);
    return catalogUrl("task",{task:row.id,summary_todo:row.id,...(validSummaryDay(day)?{summary_day:day}:{})});
  }
  function summaryTodoRow(row,now) {
    const url=summaryTodoUrl(row);
    const next=todoNext[row.state]||"查看任务";
    return [esc(row.objective),esc(row.assignee||todoRole[row.responsible]||"未登记"),
      esc(runtimeId(row.runtime_authorization_request_id)?"待处理运行时授权例外":todoReason[row.reason]||"待核实"),esc(todoElapsed(row.at,now)),
      (runtimeTodoAction(row)||
        '<a href="'+esc(url.href)+'" data-summary-todo="'+esc(row.id)+'" aria-label="'+esc(next+" #"+row.id)+'">'+next+'</a>')];
  }
  const runtimeTodoAction=row=>runtimeActionLink(row.runtime_authorization_request_id,"打开授权例外");
  const summaryTime = value => value==null ? "未记录" : new Intl.DateTimeFormat("zh-CN",{
    timeZone:"Asia/Shanghai",month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",hour12:false
  }).format(value*1000);
  const heatLevel = count => count===0?0:count<=5?1:count<=10?2:count<=15?3:4;
  const summaryStates = {login_required:"待登录协助",assist_interrupted:"协助中断·待恢复",
    assist_material:"待补齐材料",assist_decision:"待业务裁决",
    no_online_runner:"无在线执行机",leader_slot_starvation:"占槽阻塞队列",
    repeated_no_progress:"反复无进展",stalled_draining_exit:"退出待确认卡滞",
    stalled_in_progress:"进行中疑似停滞",
    needs_clarification:"待澄清",no_progress:"运行无进展",repeated_failure:"反复失败",stop_pending:"等待停跑回执",
    blocked:"阻塞",stopped:"已停跑",inconclusive:"待核实",unknown:"回执待查证",expired:"执行租约已到期",open_defect:"缺陷未关闭"};
  function summaryStatus(value, name=summaryStates[value] || label(value)) {
    return '<span class="badge platform-status" data-state="'+esc(value)+'">'+esc(name)+'</span>';
  }

  function executionHeatmap(view) {
    const byDay=new Map(view.days.map(row=>[row.day,row.count]));
    const start=Date.parse(view.first+"T00:00:00Z");
    let previousMonth="";
    const weeks=Array.from({length:12},(_,week)=>{
      const days=Array.from({length:7},(_,weekday)=>new Date(start+(week*7+weekday)*86400000).toISOString().slice(0,10));
      const month=(days.filter(day=>day<=view.today).at(-1)||days[0]).slice(5,7);
      const header=month===previousMonth?"":Number(month)+" 月";
      previousMonth=month;
      return '<div class="summary-heat-week"><span class="summary-heat-month">'+header+'</span>'+days.map(day=>{
        if (day>view.today) return '<span class="summary-heat-cell summary-heat-future" aria-hidden="true"></span>';
        const count=byDay.get(day)||0, name=day+" · "+count+" 次执行";
        return '<button type="button" class="summary-heat-cell heat-'+heatLevel(count)+'" data-action="platform_summary_day" data-value="'+day+
          '" aria-label="'+name+'" title="'+name+'" aria-pressed="'+(summaryDay?.day===day)+'"></button>';
      }).join("")+'</div>';
    }).join("");
    const legend=["0","1–5","6–10","11–15","16 次以上"].map((name,index)=>
      '<span><i class="summary-heat-cell heat-'+index+'"></i>'+name+'</span>').join("");
    return '<section class="card"><div class="card-body"><h2 class="card-title">执行活跃度</h2>'+
      '<div class="summary-heat-layout"><div class="summary-heat-grid" aria-label="每日执行次数" aria-describedby="summary-heat-description">'+
      '<div class="summary-heat-week summary-heat-axis" aria-hidden="true"><span></span>'+
      ["周一","","周三","","周五","","周日"].map(name=>'<span>'+name+'</span>').join("")+'</div>'+weeks+'</div>'+
      '<div class="summary-heat-key"><p class="text-secondary mb-0" id="summary-heat-description">近 12 周每日实际启动的执行尝试 · 北京时间</p>'+
      '<strong>执行次数 / 天</strong><div class="summary-heat-legend">'+legend+
      '</div><p class="text-secondary mb-0">选择日期查看当日执行记录</p></div></div></div></section>';
  }

  function summaryDayPanel() {
    if (!summaryDay) return "";
    const {day,rows,next_after}=summaryDay;
    const content=dayIssue?empty(dayIssue):listing(["执行尝试","任务","启动时间","当前状态"],rows.map(row=>
      ["#"+esc(row.id),summaryAttemptLink(row,day,rows.length),esc(summaryTime(row.at)),summaryStatus(row.status)]),"当日没有可见的执行尝试。");
    return '<section class="card"><header class="card-header"><h2 class="card-title" id="summary-day-title" tabindex="-1">'+day+
      ' 执行明细</h2><div class="card-actions">'+btn("收起明细","platform_summary_close",day)+'</div></header>'+
      '<div class="card-body">'+content+(next_after?btn("加载更多","platform_summary_more",next_after):"")+'</div></section>';
  }

  function summarySection(title, headers, rows, message, href, link, headingId, scrollable=false) {
    const heading=headingId?' id="'+headingId+'" tabindex="-1"':"";
    const content=rows.length?table(headers,rows,title):'<div class="card-body">'+empty(message)+'</div>';
    return '<section class="card'+(scrollable?" summary-progress":"")+'"><header class="card-header"><h2 class="card-title"'+heading+'>'+title+'</h2>'+
      (href?'<div class="card-actions">'+summaryLink(href,link)+'</div>':"")+'</header>'+
      (scrollable?'<div class="summary-progress-body">'+content+'</div>':content)+'</section>';
  }

  function summaryExceptionUrl(row) {
    if (row.source==="external_inspector") {
      return row.task_id ? catalogUrl("task",{task:row.task_id}) : catalogUrl("execution-nodes");
    }
    return catalogUrl(row.surface,{record:row.key,record_workspace:workspaceId});
  }
  function summarySpotlight(view) {
    const todo=view.todos[0];
    const exception=view.exceptions[0];
    const taskHero='<article class="minimals-summary-hero"><h2>待处理事项</h2>'+(todo?
      '<h3>'+esc(todo.objective)+'</h3><div class="minimals-hero-status"><span>'+esc(todo.display_code||("#"+todo.id))+'</span>'+
      (runtimeId(todo.runtime_authorization_request_id)?summaryStatus(todo.state,"授权例外待处理"):summaryStatus(todo.state))+'</div>'+
      (runtimeTodoAction(todo)||'<p>'+esc(todoNext[todo.state]||"查看任务")+'</p><a class="btn" href="'+esc(summaryTodoUrl(todo).href)+'">查看任务</a>'):
      '<p>当前权限范围内暂无待处理事项。</p>')+'</article>';
    const record=exception?summaryExceptionUrl(exception):null;
    const issue='<section class="card minimals-summary-exception"><div class="card-body"><h2 class="card-title">运行与接入异常</h2>'+
      (exception?'<strong>'+esc(exception.source==="external_inspector"?(exception.title||summaryStates[exception.status]||exception.status):(exception.kind==="observation_gap"?"观测不足":summaryStates[exception.status]||label(exception.status)))+'</strong>'+
        '<p>'+(exception.task_id?(esc(exception.task_display_code||("任务 #"+exception.task_id))+" · "):"空间级告警 · ")+'最近更新 '+esc(summaryTime(exception.at))+'</p>'+summaryLink(record,exception.source==="external_inspector"?(exception.task_id?"查看任务":"查看执行机"):"查看原记录"):
        '<p>'+esc(view.can_view_records?"当前权限范围内暂无异常。":"当前账号无权查看运行或接入记录。")+'</p>')+'</div></section>';
    return '<div class="minimals-summary-spotlight">'+taskHero+issue+'</div>';
  }


  function summaryExecutionTrend(view) {
    const counts = new Map(view.days.map(row => [row.day, row.count]));
    const today = Date.parse(view.today + "T00:00:00Z");
    // The server's day keys use Beijing time. Use them as calendar dates and omit the unfinished day.
    const week = Array.from({length: 7}, (_, index) => {
      const day = new Date(today - (7 - index) * 86400000).toISOString().slice(0, 10);
      return {day, count: counts.get(day) ?? 0};
    });
    const max = Math.max(1, ...week.map(row => row.count));
    const description = week.map(({day, count}) => day + " " + count + " 次").join("，");
    const bars = week.map(({count}, index) => {
      const height = count ? Math.max(4, 20 * count / max) : 2;
      return '<rect x="' + (index * 11) + '" y="' + (23 - height) +
        '" width="7" height="' + height + '" rx="1" class="' + (count ? 'trend-positive' : 'trend-zero') + '"/>';
    }).join("");
    return '<div class="summary-metric-trend"><svg viewBox="0 0 74 24" role="img" aria-label="' +
      esc("近 7 个完整日每日启动次数，北京时间，" + description) + '">' + bars +
      '</svg><span>近 7 个完整日</span></div>';
  }

  function workspaceSummary() {
    if (!overview) return needIdentity();
    if (!workspaceId) return empty("当前账号没有可查看的工作空间。");
    if (!summary || summary.workspace_id!==workspaceId) return summaryIssue
      ? '<div class="alert alert-danger" role="alert">'+esc(summaryIssue)+' '+btn("重试","platform_summary_refresh")+'</div>'
      : '<p class="text-secondary" role="status">正在读取工作概览…</p>';
    const view=summary;
    const current=overview.workspaces.find(item=>item.id===workspaceId);
    const metrics = [
      ["累计任务总数", "tasks", "项目任务与空间直属任务", "M6 5h12v16H6z M9 3h6v4H9z M9 12h6 M9 16h4"],
      ["累计执行总数", "executions", "实际启动的尝试，含重试和重测", "M4 12a8 8 0 1 0 16 0 8 8 0 1 0-16 0 M10 8l5 4-5 4z"],
      ["累计脚本总数", "scripts", "按脚本去重", "M9 7l-5 5 5 5 M15 7l5 5-5 5 M13 5l-2 14"],
      ["累计缺陷总数", "defects", "已登记的可见缺陷，含已关闭", "M8 10a4 4 0 0 1 8 0v5a4 4 0 0 1-8 0z M9 4l1 3 M15 4l-1 3 M5 10l3 2 M19 10l-3 2 M4 15h4 M16 15h4 M7 20l2-2 M17 20l-2-2"],
    ].map(([title, key, hint, path]) => {
      const count = view.counts[key];
      const unavailable = count == null;
      return '<article class="card summary-metric summary-metric-' + key + '"><div class="card-body">' +
        '<span class="summary-metric-icon" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="' + path + '"/></svg></span>' +
        '<div class="summary-metric-value"><h2 class="summary-metric-name">' + title +
        '</h2><strong class="summary-number' + (unavailable ? ' summary-number-unavailable' : '') +
        '" data-summary-metric="' + key + '">' + (unavailable ? "未接入" : Number(count).toLocaleString("zh-CN")) +
        '</strong></div><div class="summary-metric-footer"><span class="summary-metric-hint">' +
        (unavailable ? "数据源尚未接入" : hint) + '</span>' +
        (key === "executions" && !unavailable ? summaryExecutionTrend(view) : "") + '</div></div></article>';
    }).join("");
    const todos=summarySection("全部待处理事项",["任务","责任人／角色","待办原因","已等待","下一步"],
      view.todos.map(row=>summaryTodoRow(row,view.as_of)), "当前权限范围内暂无待处理事项。",catalogUrl("tasks"),"查看任务","summary-todos-title");
    const progress=summarySection("任务推进",["交付范围","已完成 / 总数","进行中","阻塞"],view.progress.map(row=>[
      row.project_id?summaryLink(catalogUrl("project",{project:row.project_id}),row.project_name):"工作空间直属任务",
      esc(row.completed+" / "+row.total),esc(row.active),esc(row.blocked)
    ]),"当前权限范围内暂无任务。",catalogUrl("iterations"),"查看项目",undefined,true);
    const risks=summarySection("交付与质量风险",["风险任务","影响范围","负责人","状态"],view.risks.map(row=>
      [summaryTask(row),esc(row.project_name||"工作空间直属任务"),esc(row.assignee||"未登记"),
        summaryStatus(row.state,row.state==="failed"?"执行未通过":undefined)]),
      "当前权限范围内暂无相关风险。",catalogUrl("tasks"),"查看任务");
    const exceptions=summarySection("运行与接入异常记录",["异常记录","关联任务","最近更新","状态"],view.exceptions.map(row=>[
      summaryLink(summaryExceptionUrl(row),
        row.source==="external_inspector"?(row.title||"外部监督告警"):(row.kind==="observation_gap"?"观测不足":row.surface==="operations"?"运行监督记录":"交付回执")),
      row.task_id?summaryLink(catalogUrl("task",{task:row.task_id}),row.task_display_code||("#"+row.task_id)):"工作空间级",
      esc(summaryTime(row.at)),summaryStatus(row.status)
    ]),view.can_view_records?"当前权限范围内暂无异常。":"当前账号无权查看运行或接入记录。");
    return '<div class="summary-page"><div class="summary-subtitle workbench-scope-note text-secondary"><span>'+
      esc((current?.name||workspaceId)+" · 工作空间全局（按当前权限）")+'</span><span>更新于 '+esc(summaryTime(view.as_of))+
      '</span></div><section class="workspace-todo-surface">'+summarySpotlight(view)+'</section><div class="summary-metrics">'+metrics+
      '</div><div class="summary-activity minimals-summary-activity">'+executionHeatmap(view)+progress+'</div>'+summaryDayPanel()+
      '<div class="summary-sections">'+todos+risks+exceptions+'</div></div>';
  }

  function taskList() {
    const standalone=!engineeringMode && route()==="tasks";
    const search=taskSearch();
    const searchForm=standalone ? '<form id="test-task-search" class="task-search-form">'+
      '<label class="form-label" for="test-task-query">任务名称或编号</label>'+
      '<div class="task-search-controls"><input class="form-control" id="test-task-query" name="q" maxlength="160" value="'+
      esc(search)+'" placeholder="例如 退款回单、TSK-0020、REQ-0005 或 UUID">'+
      '<button class="btn btn-primary" type="submit"'+(taskSearchPending?' disabled aria-busy="true"':'')+
      '>'+(taskSearchPending?"搜索中…":"搜索")+'</button>'+
      (search?'<button class="btn btn-outline-secondary" type="button" data-action="platform_clear_task_search">清除搜索</button>':"")+'</div></form>' : "";
    const pendingCount=pendingIntakeCases?.total_count??summary?.pending_intake_count;
    const wsExtAlerts=standalone?(overview?.external_inspector_alerts||[]):[];
    const wsAlertsBar=wsExtAlerts.length?'<div class="mb-3">'+wsExtAlerts.slice(0,4).map(al=>{
      const cls=al.severity==="critical"?"alert-danger":"alert-warning";
      const act=al.task_id?rowLink(al.task_id,"查看任务"):(al.recommended_action==="view_execution_nodes"?btn("查看执行机","platform_execution_nodes",""):"");
      return '<div class="alert '+cls+' py-2 px-3 mb-2 small d-flex justify-content-between align-items-center"><span><strong>外部监督</strong> · '+esc(al.title)+'</span><span>'+act+'</span></div>';
    }).join("")+'</div>':"";
    const tasksTabs=standalone?wsAlertsBar+'<nav class="nav nav-tabs mb-3" aria-label="测试任务视图切换">'+
      '<button type="button" class="nav-link'+(tasksSubTab==="tasks"?' active':'')+'" data-action="platform_tasks_tab" data-value="tasks">全部任务'+(overview?.total_count!=null?' ('+esc(overview.total_count)+')':'')+'</button>'+
      '<button type="button" class="nav-link'+(tasksSubTab==="pending"?' active':'')+'" data-action="platform_tasks_tab" data-value="pending">待补齐受理单'+(pendingCount!=null?' ('+esc(pendingCount)+')':'')+'</button>'+
      '</nav>':"";
    if (standalone && tasksSubTab==="pending") {
      const pendingBody=pendingIntakeLoading?'<p role="status" class="text-secondary">正在读取待补齐受理单…</p>':
        pendingIntakeError?'<p class="alert alert-warning" role="status">'+esc(pendingIntakeError)+'</p>':
        !pendingIntakeCases?.items?.length?empty("当前工作空间暂无待补齐受理单。"):
        listing(["受理单（名称和编号）","状态","材料状态","操作"],pendingIntakeCases.items.map(item=>[
          '<strong>'+esc(item.title||"未命名受理单")+'</strong><div class="task-meta">'+
            esc(item.display_code||("REQ-"+String(item.case_number).padStart(4,"0")))+
            (item.public_id?' <button type="button" class="btn btn-link btn-sm p-0 align-baseline" data-action="platform_copy_uuid" data-value="'+esc(item.public_id)+'">复制UUID</button>':"")+
            '</div>',
          '<span class="badge bg-warning-lt">待补齐</span>',
          esc(item.material?"已登记材料，待确认归属":"待补充项目或材料"),
          '<a class="btn btn-sm btn-outline-secondary" href="'+esc(catalogUrl("project-workbench",{workspace:workspaceId,project:"__unassigned__",case_id:item.public_id||item.case_number}).href)+'">继续办理</a>'
        ]),"当前工作空间暂无待补齐受理单。");
      const pendingMore=pendingIntakeCases?.next_after?btn("加载更多受理单","platform_more_pending_cases",pendingIntakeCases.next_after):"";
      const pendingCountLine=pendingIntakeCases?'<p class="text-secondary small" role="status">共 '+esc(pendingIntakeCases.total_count??pendingIntakeCases.items.length)+' 项待补齐受理单</p>':"";
      return directoryCard("tasks","任务列表",tasksTabs+'<div class="workbench-directory-controls">'+btn("刷新列表","platform_refresh_pending_cases")+'</div>',
        pendingBody,pendingCountLine+pendingMore);
    }
    if (!overview || overviewUnmapped || overviewSearch!==search || overviewTaskCreatedSort!==activeTaskCreatedSort()) {
      const loading=search || activeTaskCreatedSort()?'<p role="status" class="text-secondary">正在读取授权范围内的任务…</p>':needIdentity();
      return standalone?directoryCard("tasks","任务列表",tasksTabs+searchForm,loading):loading;
    }
    const tasks=overview.tasks;
    const totalLabel=overview.total_count!=null?'共 '+overview.total_count+' 项 · ':'';
    const count='<p class="text-secondary small" role="status">'+totalLabel+(search?"已加载匹配任务 ":"已加载 ")+tasks.length+' 项（每页 20 项）</p>';
    const refresh=btn("刷新列表","platform_refresh_tasks");
    if (standalone) {
      return directoryCard("tasks","任务列表",tasksTabs+'<div class="workbench-directory-controls">'+searchForm+refresh+'</div>',
        '<div class="task-group">'+taskListing(tasks,"任务列表",search?"当前工作空间没有符合搜索条件的任务。":"当前范围没有可见任务。",false,true)+'</div>',
        count+more());
    }
    const toolbar='<div class="page-header m-0 task-list-toolbar"><div class="row g-2 align-items-center">'+
      '<div class="col"><h2 class="page-title">任务列表</h2>'+count+'</div><div class="col-auto cluster">'+refresh+
      btn("按编号查询","platform_query_task")+'</div></div></div>';
    return toolbar+taskGroups(tasks)+more();
  }

  function projects() {
    if (!overview) return needIdentity();
    const scope=overview.workspaces.find(space=>space.id===workspaceId);
    const query=projectSearch();
    const needle=query.toLowerCase();
    const authorized=overview.projects.filter(project=>project.workspace_id===workspaceId);
    const matches=query?authorized.filter(project=>
      [project.name,project.id].some(value=>value?.toLowerCase().includes(needle))):authorized;
    const toolbar='<div class="workbench-list-toolbar"><div><span>'+esc(scope?.name||workspaceId||"")+
      '</span><span role="status">'+(query?"匹配 "+matches.length+" 个项目":"共 "+authorized.length+" 个可见项目")+'</span></div>'+
      '<form id="test-project-search" class="project-search-form" role="search">'+
      '<label class="form-label" for="test-project-query">项目名称或标识</label><div class="project-search-controls">'+
      '<input class="form-control" id="test-project-query" name="project_q" type="search" maxlength="160" value="'+esc(query)+'">'+
      '<button class="btn btn-primary" type="submit">搜索</button>'+
      (query?'<button class="btn btn-outline-secondary" type="submit" name="clear">清除搜索</button>':"")+'</div></form></div>';
    const emptyMessage=query?"没有符合搜索条件的项目。":"当前工作空间没有可见项目。";
    return '<div class="project-list workbench-design-table">'+panel("项目列表",toolbar+listing(["项目","项目描述","类型","状态","操作"],
      matches.map((project,index)=>['<a class="projects-directory-title" href="'+esc(projectViewUrl(project,"project").href)+'"><strong>'+
        esc(project.name || project.id)+'</strong></a>'+(project.name && project.id!==project.name?
        '<div class="text-secondary small projects-directory-id">'+esc(project.id)+'</div>':""),
        project.description?'<span class="projects-directory-description" data-project-preview="'+
          esc(project.description)+'">'+esc(project.description)+'</span>':'<span class="text-secondary" aria-label="未登记项目描述">—</span>',
        esc(label(project.type)),status(project.status==="inactive"?"archived":project.status),
        projectDirectoryActions(project,index)]),
      emptyMessage,"项目列表"))+'</div>';
  }

  const projectBoardStates = {
    new:"新建",in_progress:"进行中",waiting:"等待中",completed:"已完成",
    closed:"已关闭",cancelled:"已取消",suspended:"挂起中"
  };
  let projectsView=null, projectsTicket=0, projectFeatureRequest, agentOptionsView, agentWorkLog;
  function abortAgentViewReads() {
    projectFeatureRequest?.abort();
    agentOptionsView?.controller?.abort();
    agentWorkLog?.controller?.abort();
    agentOptionsView=null;
    agentWorkLog=null;
  }

  function projectViewUrl(project,page,parameters={}) {
    const context=projectSearch();
    const present=Object.fromEntries(Object.entries(parameters).filter(([,value])=>value!=null&&value!==""));
    return catalogUrl(page,{workspace:project.workspace_id,...(project.id?{project:project.id}:{}),
      ...(project.directTask&&page==="project-workbench"?{task:project.directTask}:{}),...(context?{project_q:context}:{}),...present});
  }
  function projectViewLink(project,page,text,parameters={},primary=false) {
    return '<a class="btn '+(primary?"btn-primary":"btn-outline-secondary")+'" href="'+esc(projectViewUrl(project,page,parameters).href)+'">'+esc(text)+'</a>';
  }
  function projectDirectoryActions(project,index) {
    const link=(page,text,cls="")=>'<a class="'+cls+'" href="'+esc(projectViewUrl(project,page).href)+'">'+text+'</a>';
    const menu="project-links-"+index;
    const edit=project.can_edit_profile?
      '<button type="button" id="project-profile-'+esc(project.id)+'" data-project-edit="'+esc(project.id)+'">编辑</button>':"";
    return '<nav class="projects-directory-actions" aria-label="'+esc((project.name||project.id)+" 的操作")+'">'+
      link("project-workbench","智能体视图","dir-agent")+link("project-board","看板","dir-board")+edit+
      '<button type="button" popovertarget="'+menu+'" data-directory-more>更多 ▾</button>'+
      '<div class="directory-links" id="'+menu+'" popover="auto">'+link("project","项目详情")+
      link("project-workbench","智能体视图","dir-agent-alt")+link("project-board","项目看板","dir-board-alt")+'</div></nav>';
  }

  region.addEventListener("click",event=>{
    const more=event.target.closest("[data-directory-more]");
    if(more){
      const menu=document.getElementById(more.getAttribute("popovertarget"));
      const rect=more.getBoundingClientRect();
      menu.style.left=Math.max(8,Math.min(innerWidth-176,rect.right-168))+"px";
      menu.style.top=(rect.bottom+168>innerHeight?Math.max(8,rect.top-160):rect.bottom+4)+"px";
      return;
    }
    const edit=event.target.closest("[data-project-edit]");
    if(!edit || writePending || route()!=="iterations") return;
    const space=workspaceId,actor=accountIdentity?.principal_id;
    const project=overview?.projects.find(p=>p.workspace_id===space && p.id===edit.dataset.projectEdit);
    if(!project?.can_edit_profile) return;
    const samePage=()=>route()==="iterations" && workspaceId===space && accountIdentity?.principal_id===actor;
    const fields=terms([["项目标识",project.id]])+
      '<div><label class="form-label required" for="profile-name">项目名称</label>'+
      '<input id="profile-name" class="form-control" name="name" required autofocus value="'+esc(project.name||project.id)+'"></div>'+
      '<div><label class="form-label" for="profile-description">项目描述</label>'+
      '<textarea id="profile-description" class="form-control" name="description" rows="4" aria-describedby="profile-hint">'+
      esc(project.description||"")+'</textarea><div id="profile-hint" class="form-hint">选填，最多 2000 字。清空后移除描述。</div></div>';
    platformDialog("编辑项目","",fields,"保存",async data=>{
      if(!samePage()) throw new Error("当前范围已变化，请重新打开项目。");
      const name=data.get("name").trim(),description=data.get("description").replace(/\r\n?/g,"\n").trim();
      if(!name || [...name].length>128 || /[\x00-\x1f\x7f-\x9f]/.test(name)){
        $("#profile-name").focus();
        throw new Error("请输入 1～128 字的项目名称，不能含控制字符。");
      }
      if([...description].length>2000 || /[\x00-\x09\x0b-\x1f\x7f-\x9f]/.test(description)){
        $("#profile-description").focus();
        throw new Error("项目描述最多 2000 字，除换行外不能含控制字符。");
      }
      try {
        await request("/v1/workbench/scope-admin",{operation:"project_profile",workspace_id:space,id:project.id,
          expected_name:project.name||project.id,expected_description:project.description??"",name,description});
      } catch(error) {
        if(error.status===409) {
          await refreshOverview().catch(()=>{});
          throw new Error("项目已变更或不可用。草稿已保留，请复制后重新打开并核对最新内容。");
        }
        if(error.status===403) throw new Error("当前账号没有此项目的管理权限。");
        throw error;
      }
      if(!samePage()) return false;
      scopeCatalog=null;
      scopeCatalogGeneration++;
      await refreshOverview().catch(()=>{throw new Error("服务器已接收保存，但列表刷新失败。请重试以核对结果。");});
      if(!samePage()) return false;
      const actual=overview.projects.find(p=>p.id===project.id && p.workspace_id===space);
      if(actual?.name!==name || (actual.description??"")!==description)
        throw new Error("回读内容与本次提交不一致，请保留草稿并刷新核对。");
      const hidden=!document.getElementById(edit.id);
      notice(hidden?"已保存。项目不在当前结果中，请按项目标识查找。":"项目已保存。");
      if(hidden) dialog.addEventListener("close",()=>$("#test-project-query")?.focus(),{once:true});
    },{cancelLabel:"取消"});
    dialog.dataset.projectWorkspace=space;
    dialog.addEventListener("close",()=>{delete dialog.dataset.projectWorkspace;},{once:true});
  });

  const projectPreviewOverflow=anchor=>anchor.scrollHeight>anchor.clientHeight+1||anchor.scrollWidth>anchor.clientWidth+1;
  function syncProjectPreviewTabStops() {
    for(const anchor of region.querySelectorAll("[data-project-preview]:not(a)")){
      if(projectPreviewOverflow(anchor)) anchor.tabIndex=0;
      else anchor.removeAttribute("tabindex");
    }
  }
  function hideProjectPreview() {
    if(!projectPreviewAnchor) return;
    projectPreviewAnchor.removeAttribute("aria-describedby");
    projectPreview.hidden=true;
    projectPreviewAnchor=null;
  }
  function showProjectPreview(anchor) {
    if(anchor===projectPreviewAnchor||(!anchor.matches("a")&&!projectPreviewOverflow(anchor))) return;
    hideProjectPreview();
    if(!projectPreview){
      projectPreview=document.createElement("div");
      projectPreview.id="project-preview-tooltip";
      projectPreview.className="project-preview-tooltip";
      projectPreview.setAttribute("role","tooltip");
      projectPreview.addEventListener("pointerleave",event=>{
        if(!projectPreviewAnchor?.contains(event.relatedTarget)&&!projectPreviewAnchor?.matches(":focus-visible")) hideProjectPreview();
      });
      document.body.append(projectPreview);
    }
    projectPreviewAnchor=anchor;
    projectPreview.textContent=anchor.dataset.projectPreview;
    projectPreview.hidden=false;
    positionProjectPreview(anchor);
    if(projectPreviewAnchor&&!anchor.hasAttribute("aria-label")) anchor.setAttribute("aria-describedby",projectPreview.id);
  }
  function positionProjectPreview(anchor) {
    const rect=anchor.getBoundingClientRect(), margin=8;
    if(rect.bottom<=0||rect.top>=innerHeight||rect.right<=0||rect.left>=innerWidth){
      hideProjectPreview();
      return;
    }
    const width=projectPreview.offsetWidth,height=projectPreview.offsetHeight;
    const below=rect.bottom+margin+height<=innerHeight;
    projectPreview.style.left=Math.max(margin,Math.min(rect.left,innerWidth-width-margin))+"px";
    projectPreview.style.top=Math.max(margin,Math.min(below?rect.bottom:rect.top-height,innerHeight-height-margin))+"px";
  }
  region.addEventListener("pointerover",event=>{
    const anchor=event.target.closest("[data-project-preview]");
    if(anchor) showProjectPreview(anchor);
  });
  region.addEventListener("pointerout",event=>{
    const anchor=projectPreviewAnchor;
    if(anchor?.contains(event.target)&&!anchor.contains(event.relatedTarget)&&
      !projectPreview.contains(event.relatedTarget)&&!anchor.matches(":focus-visible")) hideProjectPreview();
  });
  region.addEventListener("focusin",event=>{
    const anchor=event.target.closest("[data-project-preview]");
    if(anchor) showProjectPreview(anchor);
  });
  region.addEventListener("focusout",event=>{
    if(projectPreviewAnchor?.contains(event.target)) hideProjectPreview();
  });
  window.addEventListener("resize",()=>{
    hideProjectPreview();
    syncProjectPreviewTabStops();
  });
  window.addEventListener("hashchange",hideProjectPreview);
  window.addEventListener("scroll",event=>{
    if(projectPreviewAnchor&&event.target!==projectPreview) positionProjectPreview(projectPreviewAnchor);
  },true);
  document.addEventListener("keydown",event=>{
    if(event.key==="Escape"&&projectPreviewAnchor){event.preventDefault();hideProjectPreview();}
  });

  function projectDetailChrome(project) {
    const canCreate=workspaceAllows("task.create",project.workspace_id,project.id,"project",project.id);
    return '<header class="project-detail-header"><nav class="project-detail-links" aria-label="项目导航">'+
      '<a href="'+esc(projectListUrl().href)+'">返回测试项目</a>'+
      '<a href="'+esc(projectViewUrl(project,"project-workbench").href)+'">智能体视图</a>'+
      '<a href="'+esc(catalogUrl("runtime-authorization",{authorization_project:project.id}).href)+'">运行时授权</a></nav>'+
      (canCreate?btn("发起项目任务","platform_project_create","",true):"")+'</header>'+
      projectDetailTabs(project);
  }
  function projectParams() {
    const params=new URLSearchParams(location.search);
    const keys=route()==="project-board"?["q","assignee","task_type","mine"]:["agent","session","delegation","decision","task","scope_task","history"];
    return Object.fromEntries(keys.filter(key=>params.get(key)).map(key=>[key,params.get(key)]));
  }
  function projectFeatureKey() {
    const project=route()==="project-workbench"?agentViewTarget():selectedProject();
    const params=projectParams();
    delete params.history;
    return project && JSON.stringify([accountIdentity?.principal_id,project.workspace_id,project.id,route(),params]);
  }
  async function loadProjectsFeature(column="") {
    if(route()==="project-workbench"&&!avLegacy()) return;
    const project=route()==="project-workbench"?agentViewTarget():selectedProject();
    if(route()==="project-workbench"&&project) {
      const url=new URL(location.href);
      if(!project.directTask){
        if(!url.searchParams.has("project")){
          url.searchParams.set("project",project.id);
          url.searchParams.set("workspace",project.workspace_id);
        }
        if(url.searchParams.has("log_task")){
          const task=agentViewScope(url.searchParams);
          if(task&&!url.searchParams.has("scope_task")&&!url.searchParams.has("task")) url.searchParams.set("scope_task",task);
          url.searchParams.delete("log_task");
        }
        if(url.href!==location.href) history.replaceState(history.state,"",url);
      }
      if(!project.directTask){
        try {sessionStorage.setItem(agentProjectMemory(),project.id);} catch {}
        void syncAgentViewOptions(project);
      }
      void syncAgentWorkLog(project);
    }
    const key=projectFeatureKey();
    if(!project || !projectsFeature(route()) || (!column && projectsView?.key===key)) return;
    const board=route()==="project-board";
    const eventsPage=column==="events";
    const previous=column && projectsView?.key===key?projectsView.data:null;
    const cursors=previous?{...projectsView.cursors}:{};
    const cursor=cursors[column];
    if(column && (!previous || (board?cursor===null:eventsPage?previous.next_event_before==null:previous.next_after==null))) return;
    const scrollLeft=column?region.querySelector(".project-board-scroll")?.scrollLeft:undefined;
    const ticket=++projectsTicket;
    projectsView={key,data:previous,cursors,loading:true};
    display();
    if(scrollLeft!==undefined && region.querySelector(".project-board-scroll")) region.querySelector(".project-board-scroll").scrollLeft=scrollLeft;
    const params=projectParams();
    const query=new URLSearchParams(board?params:Object.fromEntries(
      ["session","delegation","decision","task"].filter(name=>params[name]).map(name=>[name+"_id",params[name]])));
    const taskScope=agentViewScope();
    if(!board&&taskScope) query.set("task_id",taskScope);
    if(!board&&params.agent&&Object.hasOwn(projectAgentRoles,params.agent)) query.set("role_id",params.agent);
    if(column && board) {
      query.set("status",column);
      if(cursor) query.set("after",cursor);
    } else if(eventsPage) {
      query.set("event_before",previous.next_event_before);
    } else if(previous) {
      query.set("after",previous.next_after);
    }
    const endpoint=project.directTask?agentDirectEndpoint(project):agentProjectEndpoint(project)+(board?"/board":"/agents");
    const controller=new AbortController();
    projectFeatureRequest?.abort();
    projectFeatureRequest=controller;
    try {
      const broad=!project.directTask&&!board&&!column&&["agent","session","delegation","decision","task"].some(param=>params[param]);
      const [result,agentOverview]=await Promise.all([
        request(endpoint+"?"+query,undefined,undefined,controller.signal),
        broad?request(endpoint+(taskScope?"?task_id="+taskScope:""),undefined,undefined,controller.signal).catch(()=>null):Promise.resolve(previous?.agent_overview)
      ]);
      if(controller.signal.aborted||ticket!==projectsTicket || key!==projectFeatureKey()) return;
      if(agentOverview) result.agent_overview=agentOverview;
      if(previous && board) {
        const rows=new Map([...projectRows(previous.items),...projectRows(result.items)].map(task=>[task.id,task]));
        cursors[column]=result.next_after===cursor?null:result.next_after??null;
        result.items=[...rows.values()];
      } else if(eventsPage) {
        const parts=[...projectRows(previous.events),...projectRows(result.events)];
        result.events=[...new Map(parts.map(item=>[item.id,item])).values()];
        if(result.next_event_before===previous.next_event_before) result.next_event_before=null;
      } else if(previous) {
        for (const name of ["delegations","sessions","decisions","related_tasks"]) {
          result[name]=[...new Map([...projectRows(previous[name]),...projectRows(result[name])].map(item=>
            [JSON.stringify([item.id,item.delegation_id]),item])).values()];
        }
        if(result.next_after===previous.next_after) result.next_after=null;
      }
      projectsView={key,data:result,cursors};
    } catch(error) {
      if(controller.signal.aborted||ticket!==projectsTicket || key!==projectFeatureKey()) return;
      const missing=[403,404].includes(error.status);
      projectsView={key,data:missing?null:previous,cursors,missing,error:missing?"当前项目或目标不可查看。":"暂时无法读取项目，请重试。"};
    }
    display();
    if(scrollLeft!==undefined && region.querySelector(".project-board-scroll")) region.querySelector(".project-board-scroll").scrollLeft=scrollLeft;
    if(board && !projectsView.error) void restoreProjectBoard();
    if(!board && !projectsView.error) restoreProjectLinkFocus(region);
  }
  const projectRows=value=>Array.isArray(value)?value:[];
  function projectsPageContent(render,withHeader=true,target=selectedProject()) {
    if(!overview) return needIdentity();
    const project=target;
    if(!project) return panel("项目",empty("当前项目不可查看。")+
      '<a class="btn btn-outline-secondary" href="'+esc(projectListUrl().href)+'">返回测试项目</a>');
    const state=projectsView?.key===projectFeatureKey()?projectsView:null;
    const feedback=state?.error?'<p role="alert">'+esc(state.error)+'</p>'+
      (!state.missing?'<button type="button" class="btn btn-outline-secondary" data-project-feature="retry">重试</button>':""):
      !state?.data?'<p role="status">正在读取项目…</p>':"";
    return (withHeader?projectDetailChrome(project):"")+feedback+(state?.data?render(project,state.data,state.loading):"");
  }
  function projectTaskUrl(taskId,project,parameters={}) {
    return projectViewUrl(project,"task",{task:taskId,...parameters});
  }
  function projectsTaskScopeMismatch(task) {
    const params=new URLSearchParams(location.search);
    const project=params.get("project");
    return Boolean(task&&project&&(task.workspace_id!==params.get("workspace")||task.project_id!==project));
  }
  const projectStage = value=>({
    planning:"制定计划",in_progress:"执行",awaiting_acceptance:"验收",archived:"已归档",done:"已归档",
    received:"已受理",ready:"待领取",claimed:"已领取",loaded:"已装载",running:"执行中",
    submitted:"已提交",review_pending:"独立审核",audit_recorded:"审核已记录",blocked:"等待处理",
    rework:"返工",acceptance_blocked:"验收受阻"
  })[value]||(value?tr(value)||value:"");
  const boardReturnParameters = params => Object.fromEntries(
    ["q","assignee","task_type","mine"].filter(key=>params[key]).map(key=>["board_"+key,params[key]]));

  const taskControlLabels = Object.freeze({
    pause:"暂停任务", resume:"恢复任务", stop:"停止当前执行", cancel:"取消任务",
    restart:"按原清单重新执行"
  });
  const taskControlStates = Object.freeze({
    resume_pending:"等待中 · 恢复待分派",pausing:"正在暂停", stopping:"正在停止", cancelling:"正在取消",
    suspended:"挂起中", execution_stopped:"当前执行已停止", cancelled:"已取消"
  });
  const taskControlEndpoint = id => taskScopeRoute(id)+"/lifecycle-control";
  const taskControlRetries = new Map();
  const taskControlPermission = "workspace.task.lifecycle.control";
  const taskControlDto = record => record?.task_control ?? null;
  let taskControlDialog = null;

  function taskControlEntry(id, readonly=false) {
    return btn("查看执行状态","platform_task_lifecycle_view",id+(readonly?":readonly":""));
  }

  function taskControlAttemptResults(control) {
    const rows=projectRows(control?.attempt_results).filter(row=>row.late_outcome!=null);
    if (!rows.length) return "";
    return '<section class="workbench-task-control-impact"><h3 class="h6">本轮结束后收到的历史结果</h3>'+listing(
      ["尝试／代次","迟到结论","记录时间"],rows.map(row=>[
        esc("#"+row.attempt_id+" / "+row.generation),esc(reportQuality(row.late_outcome)),
        esc(row.late_recorded_at==null?"":timestamp(row.late_recorded_at))
      ]),"","迟到结果")+'</section>';
  }

  function taskControlNotice(control, expanded=false) {
    const label=control?.resume_pending?taskControlStates.resume_pending:control&&taskControlStates[control.state];
    if (!label) return "";
    const facts=expanded?[
      ["操作人",control.actor_id],["原因",control.reason],
      ["请求时间",control.requested_at==null?null:timestamp(control.requested_at)],
      ["生效时间",control.effective_at==null?null:timestamp(control.effective_at)]
    ].filter(([,value])=>value):[];
    return '<div class="workbench-task-control-status"'+(expanded?' role="status"':"")+'>'+
      '<strong>'+esc(label)+'</strong>'+
      (control.exit_pending===true?'<span>已停止派发新工作 · 退出待确认</span>':"")+
      (control.impact?.external_effects_pending===true?'<span>外部操作结果待核实</span>':"")+
      (facts.length?terms(facts.map(([name,value])=>[esc(name),esc(value)])):"")+'</div>';
  }

  function taskControlButton(id, action, primary=false) {
    return btn(taskControlLabels[action],"platform_task_lifecycle",id+":"+action,primary);
  }

  function taskControlButtons(id, control, board=false) {
    if (!control || !Array.isArray(control.allowed_actions)) return "";
    const allowed=Object.keys(taskControlLabels).filter(key=>control.allowed_actions.includes(key));
    const primary=board?null:allowed.find(key=>["resume","restart","pause"].includes(key));
    const more=allowed.filter(key=>key!==primary);
    const blocked=projectRows(control.unavailable_actions).filter(row=>
      Object.hasOwn(taskControlLabels,row?.action)&&typeof row.reason==="string"&&row.reason);
    if (!primary&&!more.length&&!blocked.length) return "";
    return '<div class="workbench-task-control-actions">'+(primary?taskControlButton(id,primary,true):"")+
      (more.length||blocked.length?'<details class="workbench-task-control-menu"><summary class="btn btn-outline-secondary"'+
        ' aria-label="'+esc(board?"任务 #"+id+" 的控制操作":"更多任务操作")+'">'+(board?"控制":"更多")+'</summary>'+
      '<div class="workbench-task-control-menu-body">'+more.map(action=>taskControlButton(id,action)).join("")+
      blocked.map(row=>'<p class="small text-secondary">'+esc(taskControlLabels[row.action]+"："+row.reason)+'</p>').join("")+
      '</div></details>':"")+'</div>';
  }

  function taskControlImpact(preview) {
    const children=projectRows(preview.children);
    const retainedReason={retained:"保留当前状态，由该任务的原流程处理",
      retained_unproven_exclusive:"未证实仅服务本任务，保留当前状态"};
    const childRows=rows=>rows.map(row=>({...row,state:label(row.status),reason:retainedReason[row.disposition]??row.reason}));
    const workers=projectRows(preview.worker_attempts).map(([id,generation,state])=>
      ({title:"执行尝试 #"+id+" · 代次 "+generation,state:label(state)}));
    const planners=projectRows(preview.planner_leases).map(([id,generation,loaded])=>
      ({title:"规划工作 #"+id+" · 代次 "+generation,state:loaded?"已装载":"已领取未装载"}));
    const groups=[
      ["当前执行及证据",workers.concat(planners)],
      ["将一并撤回的子任务",childRows(children.filter(row=>row.disposition==="cancel_with_parent"))],
      ["继续按原状态处理的子任务",childRows(children.filter(row=>row.disposition!=="cancel_with_parent"))],
      ["后置依赖",preview.dependencies],
      ["外部影响及待核实事项",preview.external_effects_pending===true?
        [{title:"外部操作",state:"结果待核实"}]:preview.external_effects]
    ];
    return groups.map(([title,items])=>{
      const rows=projectRows(items);
      if (!rows.length) return "";
      return '<details class="card task-impact-card"><summary class="task-impact-summary"><span>'+esc(title)+'</span><span class="badge bg-secondary-lt">'+rows.length+'</span></summary><div class="card-body pt-2"><ul class="task-impact-list">'+
        rows.map(row=>'<li><div class="task-impact-row"><strong>'+esc(row.title??(row.task_id?"任务 #"+row.task_id:""))+'</strong>'+
          (row.state?'<span class="badge bg-secondary-lt">'+esc(row.state)+'</span>':"")+'</div>'+(row.reason?'<p class="text-secondary small mb-0 mt-1">'+esc(row.reason)+'</p>':"")+'</li>').join("")+
        '</ul></div></details>';
    }).join("");
  }

  function taskControlContextCurrent(state) {
    return taskControlDialog===state&&dialog.open&&state.url===location.href&&
      state.actor===accountIdentity?.principal_id;
  }

  function taskControlDialogContent(state, body, operation=null) {
    dialogContent(taskControlLabels[state.action]||"执行状态",'<p class="text-secondary">任务 #'+state.id+'</p>'+body,operation);
  }

  function taskControlBack(state) {
    return state.fromReport?btn("返回报告","platform_task_lifecycle_back_report"):btn("返回任务","dialog_close");
  }

  function taskControlDialogRetry(state, message) {
    taskControlDialogContent(state,'<p role="status">'+esc(message)+'</p><div class="cluster">'+
      btn("返回任务","dialog_close")+btn("重新读取影响","platform_task_lifecycle_retry","",true)+'</div>');
  }

  async function readTaskControlPreview(state, message="") {
    taskControlDialogContent(state,'<p role="status">正在读取可办状态与影响…</p>'+btn("返回任务","dialog_close"));
    try {
      const preview=await request(taskControlEndpoint(state.id));
      if (!taskControlContextCurrent(state)) return;
      const notice=message?'<p role="status">'+esc(message)+'</p>':"";
      const prior=taskControlRetries.get(state.retryKey);
      if (!prior&&(!(preview?.allowed_actions??[]).includes(state.action) || preview.version==null || preview.scope_version==null ||
        preview.task_version==null || (state.action==="cancel"&&!preview.impact_digest) ||
        (state.action==="restart"&&!preview.restart_manifest_digest))) {
        taskControlDialogContent(state,notice+'<p role="status">'+esc(preview?.reason||"当前不可办理此操作。")+'</p>'+
          taskControlNotice(preview,true)+btn("返回任务","dialog_close"));
        return;
      }
      state.preview=preview;
      const reason=state.reason??"";
      const field=["pause","stop","cancel"].includes(state.action)?'<label class="form-label" for="task-control-reason">'+
        (state.action==="cancel"?"取消原因":"办理原因（可选）")+'</label>'+
        '<textarea id="task-control-reason" name="reason" class="form-control" maxlength="500"'+
        (state.action==="cancel"?' required':"")+'>'+esc(reason)+'</textarea>':"";
      const submit=prior?"查询上次请求":
        ({cancel:"确认取消任务"})[state.action]||taskControlLabels[state.action];
      let form=inputForm(taskControlImpact(preview?.impact??{})+
        (state.action==="resume"&&preview?.checkpoint_resume_available===false?
          '<p>当前没有可核实的续跑检查点。</p>':"")+
        (preview?.message?'<p>'+esc(preview.message)+'</p>':"")+
        (prior?'<p role="status">上次请求的接收情况待核实。再次查询沿用同一请求。</p>':field),
        submit,{cancelLabel:"返回任务"});
      if (state.action==="cancel"&&!prior) form=form.replace('btn btn-primary" type="submit"','btn btn-danger" type="submit"');
      taskControlDialogContent(state,notice+form,{platform:true,operation:formData=>submitTaskControl(state,formData)});
      dialog.querySelector('[data-action="dialog_close"]')?.focus();
    } catch (error) {
      if (!taskControlContextCurrent(state)) return;
      if ([403,404].includes(error.status)) {
        taskControlDialogContent(state,'<p role="status">此任务或控制操作当前不可用。</p>'+btn("返回任务","dialog_close"));
      } else taskControlDialogRetry(state,"暂时无法读取影响，请重新读取。");
    }
  }

  async function refreshTaskControlSurface(state) {
    if (state.url!==location.href||state.actor!==accountIdentity?.principal_id) return;
    if(route()==="tasks"){
      const limit=overview?.tasks?.length||0;
      const scan=region.querySelector(".task-group .table-responsive")?.scrollLeft;
      await refreshOverview();
      while(state.url===location.href && state.actor===accountIdentity?.principal_id && overview?.next_after && overview.tasks.length<limit){
        const cursor=overview.next_after;
        await refreshOverview(cursor);
        if(cursor===overview?.next_after)break;
      }
      if(state.url!==location.href||state.actor!==accountIdentity?.principal_id)return;
      const scroller=region.querySelector(".task-group .table-responsive");
      if(scroller&&scan!=null)scroller.scrollLeft=scan;
      if(!dialog.open)focusTaskAction(state);
      return;
    }
    if (route()==="task"&&String(scopedTask()?.id)===String(state.id)) {
      await load(state.id,false);
      return;
    }
    if (route()==="project-board") {
      const scroll=region.querySelector(".project-board-scroll")?.scrollLeft;
      projectsView=null;
      await loadProjectsFeature();
      const board=region.querySelector(".project-board-scroll");
      if (board&&scroll!=null) board.scrollLeft=scroll;
    }
  }

  function focusTaskAction(state){
    const row=region.querySelector('[data-action="platform_task"][data-value="'+state.id+'"]')?.closest(".task-row-actions");
    const target=row?.querySelector('[data-value="'+state.id+':'+state.action+'"]')||row?.querySelector("button");
    target?.focus({preventScroll:true});
  }
  async function submitTaskControl(state, formData) {
    if(state.submitting)return false;
    state.submitting=true;
    try{return await sendTaskControl(state,formData);}finally{state.submitting=false;}
  }
  async function sendTaskControl(state, formData) {
    if (!taskControlContextCurrent(state)) return false;
    state.reason=String(formData.get("reason")??state.reason??"").trim();
    const payload=taskControlRetries.get(state.retryKey)??{
      action:state.action, request_key:crypto.randomUUID(), expected_version:state.preview.version,
      expected_scope_version:state.preview.scope_version, expected_task_version:state.preview.task_version,
      impact_digest:state.action==="cancel"?state.preview.impact_digest:null,
      manifest_digest:state.action==="restart"?state.preview.restart_manifest_digest:null, reason:state.reason||null
    };
    taskControlRetries.set(state.retryKey,payload);
    let result;
    try {
      result=await request(taskControlEndpoint(state.id),payload);
    } catch (error) {
      if (!taskControlContextCurrent(state)) return false;
      if (error.status===409) {
        taskControlRetries.delete(state.retryKey);
        await refreshTaskControlSurface(state).catch(()=>{});
        if(!taskControlContextCurrent(state))return false;
        await readTaskControlPreview(state,"任务状态或影响范围已变化，请核对最新内容后再决定。");
      } else if ([400,403,404,422].includes(error.status)) {
        taskControlRetries.delete(state.retryKey);
        if (error.status===403||error.status===404) {
          taskControlDialogContent(state,'<p role="status">当前已无法办理该任务。</p>'+btn("返回任务","dialog_close"));
        } else throw error;
      } else {
        taskControlDialogRetry(state,"未收到协调端回执，当前无法确认请求是否已接收。");
      }
      return false;
    }
    taskControlRetries.delete(state.retryKey);
    if (!taskControlContextCurrent(state)) return false;
    const facts=taskControlNotice(result,true);
    taskControlDialogContent(state,(facts||'<p role="status">已收到协调端响应，请重新读取任务的当前状态。</p>')+
      taskControlImpact(result?.impact??{})+taskControlAttemptResults(result)+
      '<div class="cluster">'+btn("返回任务","dialog_close")+btn("刷新状态","platform_task_lifecycle_status","")+'</div>');
    void refreshTaskControlSurface(state).catch(()=>{});
    return false;
  }

  async function readTaskControlStatus(state) {
    try {
      const result=await request(taskControlEndpoint(state.id));
      if (!taskControlContextCurrent(state)) return;
      const actions=state.action==="view"&&!state.readonly?
        Object.keys(taskControlLabels).filter(action=>result?.allowed_actions?.includes(action))
          .map(action=>taskControlButton(state.id,action)).join(""):"";
      const available=state.action==="view"&&!state.readonly&&!actions?
        '<p class="text-secondary">当前无可办理的执行控制操作。</p>':"";
      taskControlDialogContent(state,(taskControlNotice(result,true)||'<p role="status">当前没有进行中的任务级控制。</p>')+
        taskControlImpact(result?.impact??{})+taskControlAttemptResults(result)+available+
        '<div class="cluster">'+actions+taskControlBack(state)+btn("刷新状态","platform_task_lifecycle_status","")+'</div>');
      if (state.action!=="view") await refreshTaskControlSurface(state).catch(()=>{});
    } catch (error) {
      if (!taskControlContextCurrent(state)) return;
      taskControlDialogContent(state,'<p role="status">'+
        ([403,404].includes(error.status)?"此任务或控制记录当前不可查看。":"暂时无法读取最新状态。")+
        '</p><div class="cluster">'+taskControlBack(state)+
        ([403,404].includes(error.status)?"":btn("刷新状态","platform_task_lifecycle_status",""))+'</div>');
    }
  }

  function restoreTaskControlReport() {
    const state=taskControlDialog;
    if (!state?.fromReport||!taskControlContextCurrent(state)) return;
    taskControlDialog=null;
    renderReport(state.fromReport);
    dialog.querySelector('[data-action="platform_task_lifecycle_view_report"]')?.focus();
  }

  dialog.addEventListener("cancel",event=>{
    if (!taskControlDialog?.fromReport||writePending) return;
    event.preventDefault();
    restoreTaskControlReport();
  });

  dialog.addEventListener("close",()=>{
    const state=taskControlDialog;
    if (!state) return;
    taskControlDialog=null;
    if (state.url!==location.href||state.actor!==accountIdentity?.principal_id) return;
    requestAnimationFrame(()=>{
      if (dialog.open||state.url!==location.href||state.opener?.isConnected) return;
      if(route()==="tasks"){focusTaskAction(state);return;}
      const action=[...document.querySelectorAll('[data-action="platform_task_lifecycle"]')].find(node=>
        node.dataset.value===state.id+":"+state.action&&!node.closest("details:not([open])"));
      const card=document.querySelector('[data-project-board-task="'+state.id+'"]');
      const fallback=state.column&&region.querySelector('[data-project-column="'+CSS.escape(state.column)+'"] h2');
      const target=action||card||fallback||document.querySelector("#direct-header h1, #direct-header h2, main h1");
      if (!target) return;
      if (!target.matches("a,button,summary,[tabindex]")) target.tabIndex=-1;
      target.focus({preventScroll:true});
    });
  });

  document.addEventListener("keydown",event=>{
    if (event.key!=="Escape"||dialog.open) return;
    const menu=event.target.closest?.("details.workbench-task-control-menu[open]");
    if (!menu) return;
    event.preventDefault();
    menu.open=false;
    menu.querySelector("summary")?.focus();
  });

  function projectTaskCard(project,task,params) {
    const id=existingId(task.id);
    if(!id) return "";
    const roleLabel=projectTaskAgentType(task.role_id);
    const href=projectTaskUrl(id,project,{board_task:id,...boardReturnParameters(params)});
    const facts=[["任务状态",task.leader_phase?label(taskState(task)):null],["阶段",leaderStage(task)||projectStage(task.stage)],["负责人",projectAgentAssignee(task)],
      ["下一步",task.next_action],["等待原因",task.blocked_reason?tr(task.blocked_reason):null],
      ["质量结论",task.quality?tr(task.quality):null],["实际构建",projectRows(task.observed_builds).join("、")],
      ["审核对象",task.reviewed_task_id?"#"+task.reviewed_task_id:null]].filter(([,value])=>value);
    const title=taskDisplayTitle(task.title||task.objective)||"任务 #"+id;
    return '<article class="project-task-card"><span class="text-secondary">#'+esc(id)+
      (roleLabel?' · '+esc(roleLabel):"")+'</span><h3 data-project-preview="'+esc(title)+'">'+esc(title)+'</h3>'+
      (task.pending_for_me?'<span class="badge bg-azure-lt">待我处理</span>':"")+
      (facts.length?terms(facts):"")+taskControlNotice(taskControlDto(task))+
      taskControlEntry(id)+
      '<a class="btn btn-outline-secondary" data-project-board-task="'+id+'" data-board-state="'+esc(task.board_status||"unmapped")+'" href="'+esc(href.href)+'">详情</a></article>';
  }
  function projectBoard() {
    return projectsPageContent((project,data,loading)=>{
      const params=projectParams(),q=params.q||"";
      const rows=projectRows(data.items);
      const more=(state,loaded)=>data.counts?.[state]>loaded&&projectsView?.cursors?.[state]!==null?
        '<button type="button" class="btn btn-outline-secondary project-board-more" data-project-feature="more" data-board-state="'+state+'"'+
        (loading?' disabled':"")+'>加载本列</button>':"";
      const columns=Object.entries(projectBoardStates).map(([key,title])=>{
        const tasks=rows.filter(task=>task.board_status===key);
        const count=data.counts?.[key];
        return '<section class="project-board-column" data-project-column="'+key+'" aria-label="'+title+'"><h2>'+title+
          (Number.isSafeInteger(count)?'<span class="badge">'+count+'</span>':"")+'</h2>'+
          (tasks.map(task=>projectTaskCard(project,task,params)).join("")||
            (count?empty("本列任务尚未加载。"):empty("暂无任务。")))+more(key,tasks.length)+'</section>';
      }).join("");
      const unmapped=rows.filter(task=>!Object.hasOwn(projectBoardStates,task.board_status));
      return '<form id="project-board-search" role="search" class="projects-search">'+
        '<div class="projects-filter-field projects-filter-search"><label for="project-board-query">任务编号或标题</label><input type="search" class="form-control" id="project-board-query" name="q" maxlength="160" value="'+esc(q)+'"></div>'+
        '<div class="projects-filter-field"><label for="project-board-assignee">负责人名称或标识</label><input class="form-control projects-assignee" id="project-board-assignee" name="assignee" maxlength="160" value="'+esc(params.assignee||"")+'"></div>'+
        '<div class="projects-filter-field"><label for="project-board-type">智能体类型</label><select class="form-select" id="project-board-type" name="task_type">'+
        '<option value="">全部</option>'+["test-leader","test-worker","test-auditor","test-asset","test-repeator"].map(type=>
          '<option value="'+type+'"'+(params.task_type===type?' selected':"")+'>'+esc(projectAgentLabel(type))+'</option>').join("")+'</select></div>'+
        '<div class="cluster projects-filter-actions">'+
        '<label class="projects-mine"><input type="checkbox" name="mine" value="true"'+(params.mine==="true"?' checked':"")+'> 待我处理</label>'+
        '<button class="btn btn-primary" type="submit">搜索</button>'+
        (Object.values(params).some(Boolean)?projectViewLink(project,"project-board","清除筛选"):"")+'</div></form>'+
        '<div class="project-board-jump"><label for="project-board-jump">跳转到状态列</label>'+
        '<select id="project-board-jump" class="form-select"><option value="">选择状态列</option>'+
          Object.entries(projectBoardStates).map(([key,label])=>'<option value="'+key+'">'+label+
            (Number.isSafeInteger(data.counts?.[key])?' · '+data.counts[key]+' 项':"")+'</option>').join("")+'</select></div>'+
        '<div class="project-board-scroll" tabindex="0" aria-label="七状态项目看板">'+columns+'</div>'+
        (unmapped.length||data.counts?.unmapped?panel("状态未映射",listing(["任务","来源状态"],unmapped.map(task=>
          [projectTaskCard(project,task,params),esc(task.source_state||task.status||"暂无来源状态")]),"任务尚未加载。","未映射任务")+
          more("unmapped",unmapped.length)):"");
    });
  }
  function projectBoardMemory() {
    return "project-board-return:"+JSON.stringify([accountIdentity?.principal_id,workspaceId,selectedProject()?.id,projectParams()]);
  }
  function projectTaskBack(label="返回项目看板") {
    const params=new URLSearchParams(location.search);
    const id=existingId(params.get("board_task"));
    const project=params.get("project");
    if(!id || (route()==="task"&&id!==existingId(params.get("task"))) || !project || params.get("workspace")!==workspaceId) return "";
    const filters=Object.fromEntries(["q","assignee","task_type","mine"].filter(key=>params.get("board_"+key)).map(key=>[key,params.get("board_"+key)]));
    const context=projectSearch();
    const url=catalogUrl("project-board",{project,board_focus:id,...filters,...(context?{project_q:context}:{})});
    return '<a class="btn btn-outline-secondary" href="'+esc(url.href)+'">'+esc(label)+'</a>';
  }
  const agentActivity={awaiting_reply:"待答复",working:"工作中",queued:"待调度",idle:"空闲",unknown:"暂无当前活动证据"};
  const projectAgentInitials={"test-leader":"TL","test-worker":"TW","test-auditor":"A","test-asset":"TA","test-repeator":"TR"};
  function projectAgentProgress(data,agent) {
    const role=agent.role_id;
    const tasks=projectRows(data.related_tasks).filter(task=>task.role_id===role);
    const work=projectRows(data.delegations);
    const isCurrent=task=>work.some(item=>item.id===task.delegation_id&&item.historical===false);
    const labelTask=task=>[projectBoardStates[task.board_status]||tr(task.status),task.quality?reportQuality(task.quality):""].filter(Boolean).join(" · ");
    const question=projectRows(data.decisions).find(item=>item.can_decide===true&&item.state==="awaiting_decision"&&
      tasks.some(task=>task.id===item.task_id&&isCurrent(task)));
    const queued=work.find(item=>item.role_id===role&&item.historical===false&&!item.current_generation&&
      ["waiting_runner","group_open"].includes(item.dispatch?.state));
    const ready=tasks.find(item=>item.status==="ready"&&isCurrent(item));
    const state=question?"awaiting_reply":agent.activity==="working"?"working":
      queued||ready?"queued":agent.instance_id&&agent.activity==="idle"?"idle":"unknown";
    const task=tasks.find(item=>item.id===(question?.task_id??queued?.task_id??ready?.id))||
      tasks.find(item=>state==="working"&&item.status==="running")||
      [...tasks].reverse().find(isCurrent)||tasks.at(-1);
    return {state,summary:task?["任务 #"+task.id,task.title?taskDisplayTitle(task.title):"",labelTask(task)].filter(Boolean).join(" · "):
      "当前范围暂无可读关联任务"};
  }
  function projectObjectLink(project,label,parameters) {
    return '<a class="projects-object-link" href="'+esc(projectViewUrl(project,"project-workbench",{...projectWorkbenchContext(project),...parameters}).href)+'">'+esc(label)+'</a>';
  }
  function currentBoardReturn() {
    const params=new URLSearchParams(location.search);
    const keys=["board_task","board_q","board_assignee","board_task_type","board_mine"];
    return Object.fromEntries(keys.filter(key=>params.get(key)).map(key=>[key,params.get(key)]));
  }
  const projectFocusMarker="project_focus";
  const taskReturnParam="project_return_task";
  const workbenchReturnParam="project_return_workbench";
  function projectWorkbenchContext(project) {
    const previous=route()==="project-workbench"?projectReturnTarget(taskReturnParam,"#task",project):null;
    const search=new URLSearchParams(location.search);
    const sameProject=route()==="project-workbench"&&agentViewTarget()?.id===project.id;
    const scope= sameProject ? agentViewScope(search) : null;
    const logContext=sameProject?Object.fromEntries(agentLogParams.filter(key=>search.has(key)).map(key=>[key,search.get(key)])):{};
    return {...currentBoardReturn(),...logContext,...(scope?{scope_task:scope}:{}),
      ...(previous?{[taskReturnParam]:previous.pathname+previous.search+previous.hash}:{})};
  }
  const agentLogParams=["log_q","log_open","log_cursor","agent_log_return"];
  const agentViewScope=(search=new URLSearchParams(location.search))=>existingId(search.get("scope_task")||search.get("task")||search.get("log_task"));
  const agentProjectKey=project=>JSON.stringify([accountIdentity?.principal_id,project.workspace_id,project.id]);
  const agentProjectEndpoint=project=>"/v1/workbench/projects/"+encodeURIComponent(project.workspace_id)+"/"+encodeURIComponent(project.id);
  const agentDirectEndpoint=project=>"/v1/workbench/workspaces/"+encodeURIComponent(project.workspace_id)+"/agent-tasks/"+project.directTask;

  function agentTaskOptions(project,selected) {
    const rows=agentOptionsView?.key===agentProjectKey(project)?projectRows(agentOptionsView.items):[];
    const chosen=rows.some(item=>String(item.id)===String(selected));
    return '<option value="">全部任务</option>'+
      (selected&&!chosen?'<option value="'+esc(selected)+'" selected>任务 #'+esc(selected)+'</option>':"")+
      rows.map(item=>'<option value="'+esc(item.id)+'"'+(String(item.id)===String(selected)?" selected":"")+'>任务 #'+esc(item.id)+
        (item.title?' · '+esc(taskDisplayTitle(item.title)):"")+'</option>').join("");
  }
  const avLegacy=()=>new URLSearchParams(location.search).get("observe_tools")==="1";
  function renderAgentScope(project) {
    const scope=observationContext()?.scope||{},task=scope.task;
    const direct=scope.project==="__direct__",pending=scope.project==="__unassigned__";
    const enabled=direct||!!project?.id;
    const tasks=observations&&observationCurrent(observations)?observations.tasks||[]:[];
    const options=tasks.filter(t=>direct?!t.project_id:t.project_id===project?.id);
    const tools=new URL(location.href);
    tools.searchParams.set("observe_tools","1");
    return '<section class="agent-view-scope" aria-label="智能体视图范围"><div class="agent-scope-field"><label for="agent-view-project">项目范围</label>'+
      '<select id="agent-view-project" class="form-select"><option value="">工作空间全部</option>'+
      '<option value="__unassigned__"'+(pending?" selected":"")+'>待归属办件</option>'+
      '<option value="__direct__"'+(direct?" selected":"")+'>直属任务</option>'+
      agentProjects().map(item=>'<option value="'+esc(item.id)+'"'+(item.id===project?.id?" selected":"")+'>'+esc("项目 · "+(item.name||item.id))+'</option>').join("")+
      '</select></div><div class="agent-scope-field"><label for="agent-view-task">任务</label><select id="agent-view-task" class="form-select"'+
      (enabled?"":" disabled")+'><option value="">'+(pending?"尚未建单":"全部任务")+'</option>'+
      (task&&!options.some(t=>String(t.id)===String(task))?'<option selected value="'+esc(task)+'">#'+esc(task)+' · 当前筛选</option>':"")+
      options.map(t=>'<option value="'+esc(t.id)+'"'+(String(t.id)===String(task)?" selected":"")+'>'+esc("#"+t.id+" · "+(t.name||"任务"))+'</option>').join("")+
      '</select></div>'+(enabled?'<input id="av-task-filter" class="form-control" type="search" placeholder="按编号或名称查找" aria-label="查找任务">':
      '<small>'+(pending?"从 Master 选择受理号":"选择具体项目或直属任务后可筛选任务")+'</small>')+
      (project&&!avLegacy()?'<a class="btn btn-outline-secondary btn-sm" href="'+esc(tools.href)+'">项目协作与待办</a>':"")+'</section>';
  }
  region.addEventListener("input",e=>{
    if(e.target.id!=="av-task-filter") return;
    const q=e.target.value.trim().toLowerCase();
    for(const opt of region.querySelectorAll("#agent-view-task option")) opt.hidden=!!opt.value&&!opt.textContent.toLowerCase().includes(q);
  });
  async function syncAgentViewOptions(project,query="",force=false) {
    const key=agentProjectKey(project);
    if(!force&&agentOptionsView?.key===key) return;
    agentOptionsView?.controller?.abort();
    const controller=new AbortController();
    const view={key,query,controller,items:[]};
    agentOptionsView=view;
    try {
      const data=await request(agentProjectEndpoint(project)+"/board?"+new URLSearchParams({q:query}),
        undefined,undefined,controller.signal);
      view.items=projectRows(data?.items).map(item=>({...item,title:item.title||item.objective}));
    } catch (error) {
      if(controller.signal.aborted) return;
      view.error=true;
    }
    if(agentOptionsView!==view||route()!=="project-workbench"||selectedProject()?.id!==project.id) return;
    const active=document.activeElement?.id;
    const scope=region.querySelector(".agent-view-scope");
    if(scope){
      scope.outerHTML=renderAgentScope(project);
      if(["agent-view-task-query","agent-view-task"].includes(active)) region.querySelector("#"+active)?.focus();
    }
  }
  region.addEventListener("submit",event=>{
    if(event.target.id!=="agent-view-task-search") return;
    event.preventDefault();
    const project=selectedProject();
    if(project) void syncAgentViewOptions(project,String(new FormData(event.target).get("q")||"").trim(),true);
  });
  region.addEventListener("change",event=>{
    if(route()!=="project-workbench") return;
    if(event.target.id==="agent-view-project"){
      const project=agentProjects().find(item=>item.id===event.target.value);
      abortAgentViewReads();
      if(!project){try {sessionStorage.removeItem(agentProjectMemory());} catch {}}
      const selection=event.target.value;
      const scope=selection==="__unassigned__"||selection==="__direct__"?{observe_scope:selection}:{};
      location.assign(project?projectViewUrl(project,"project-workbench").href:catalogUrl("project-workbench",{workspace:workspaceId,...scope}).href);
    }else if(event.target.id==="agent-view-task"){
      const project=agentViewTarget(),id=existingId(event.target.value);
      abortAgentViewReads();
      const direct=project?.directTask||observationProjectScope()==="__direct__";
      if(direct) location.assign(catalogUrl("project-workbench",{workspace:workspaceId,observe_scope:"__direct__",...(id?{task:id}:{})}).href);
      else if(project) location.assign(projectViewUrl(project,"project-workbench",id?{scope_task:id}:{}).href);
    }
  });
  function projectReturnSnapshot(project,focus,source=location.href) {
    const target=new URL(source);
    target.searchParams.set("workspace",project.workspace_id);
    if(project.id) target.searchParams.set("project",project.id);
    else target.searchParams.delete("project");
    target.searchParams.delete(taskReturnParam);
    target.searchParams.delete("agent_log_return");
    if(target.hash==="#project-workbench") target.searchParams.delete(workbenchReturnParam);
    target.searchParams.set(projectFocusMarker,focus);
    return target.pathname+target.search+target.hash;
  }
  function agentLogState() {
    const url=new URL(location.href);
    return {url,task:agentViewScope(url.searchParams),
      query:url.searchParams.get("log_q")||"",cursor:url.searchParams.get("log_cursor")||"",
      open:url.searchParams.get("log_open")==="1"};
  }
  const agentLogKey=(project,state)=>JSON.stringify([agentProjectKey(project),state.task,state.query,state.cursor]);
  const agentLogPreviousKey=(project,state,cursor)=>"agent-log-previous:"+agentLogKey(project,{...state,cursor});
  function agentLogLink(project,row) {
    const focus="log:"+row.id;
    const task=existingId(row.task_id);
    const decision=existingId(row.decision_id),session=existingId(row.session_id),delegation=existingId(row.delegation_id);
    let target;
    if(!project.directTask&&(decision||session||delegation)){
      target=projectViewUrl(project,"project-workbench",{...projectWorkbenchContext(project),
        ...(session?{session}:{}),...(delegation?{delegation}:{}),...(decision?{decision}:{}),
        agent_log_return:projectReturnSnapshot(project,focus)});
    }else if(task) target=projectWorkbenchTaskUrl(task,project,focus,{attempt:existingId(row.attempt_id)});
    return target?'<a data-project-link-focus="'+esc(focus)+'" href="'+esc(target.href)+'">'+(decision||session||delegation?"查看工作":"任务详情")+'</a>':"—";
  }
  function renderAgentWorkLog(project) {
    const state=agentLogState();
    const view=agentWorkLog?.key===agentLogKey(project,state)?agentWorkLog:null;
    const rows=projectRows(view?.data?.items);
    const body=view?.error?'<p role="status">'+esc(view.error)+'</p>':
      !view?.data?'<p role="status">正在读取工作日志…</p>':
      '<p role="status">'+esc(view.data.total??rows.length)+' 条工作日志</p>'+
      listing(["时间","智能体／来源","任务","事件","摘要","关联"],rows.map(row=>[
        esc(timestamp(row.at)),esc([row.role_id?projectAgentLabel(row.role_id):"",row.source].filter(Boolean).join("／")),
        esc(row.task_id?["任务 #"+row.task_id,row.task_title?taskDisplayTitle(row.task_title):""].filter(Boolean).join(" · "):""),
        esc(row.event_label||row.event_type),esc(row.summary||"—"),agentLogLink(project,row)
      ]),"当前范围暂时没有可读工作日志。","智能体工作日志")+
      '<div class="cluster agent-work-log-pages"><button type="button" class="btn btn-outline-secondary" data-agent-log-page="previous"'+
      (state.cursor?"":" disabled")+'>上一页</button><button type="button" class="btn btn-outline-secondary" data-agent-log-page="next"'+
      (view.data.next_after?"":" disabled")+'>下一页</button></div>';
    const label=state.task?"任务 #"+state.task:"全部任务";
    return '<section id="agent-work-log" class="agent-work-log" aria-labelledby="agent-work-log-title"><header class="agent-work-log-head">'+
      '<div class="agent-work-log-heading"><button type="button" id="agent-work-log-toggle" class="btn btn-outline-secondary" aria-controls="agent-work-log-body"'+
      ' aria-expanded="'+state.open+'" aria-label="'+(state.open?"收起":"展开")+'智能体工作日志">'+(state.open?"▾":"▸")+'</button>'+
      '<div><h2 id="agent-work-log-title">智能体工作日志</h2><span class="text-secondary">'+esc(label)+'</span></div></div>'+
      '<form id="agent-work-log-search" class="agent-log-tools" role="search">'+
      '<div><label for="agent-work-log-q">关键词</label><input type="search" class="form-control" id="agent-work-log-q" name="q" maxlength="160"'+
      ' placeholder="任务、智能体或事件" value="'+esc(state.query)+'"></div><button type="submit" class="btn btn-primary">搜索</button></form></header>'+
      '<div id="agent-work-log-body" class="agent-work-log-body"'+(state.open?"":" hidden")+'>'+body+'</div></section>';
  }
  function paintAgentWorkLog(project) {
    const previous=region.querySelector("#agent-work-log");
    if(!previous) return;
    const focus=previous.contains(document.activeElement)?document.activeElement:null;
    previous.outerHTML=renderAgentWorkLog(project);
    if(focus?.id) document.getElementById(focus.id)?.focus({preventScroll:true});
    if(focus?.dataset.agentLogPage) region.querySelector('[data-agent-log-page="'+focus.dataset.agentLogPage+'"]:not([disabled])')?.focus({preventScroll:true});
    restoreProjectLinkFocus(region);
  }
  async function syncAgentWorkLog(project) {
    const state=agentLogState();
    if(!state.open) return;
    const key=agentLogKey(project,state);
    if(agentWorkLog?.key===key) return;
    agentWorkLog?.controller?.abort();
    const controller=new AbortController();
    const view={key,controller};
    agentWorkLog=view;
    paintAgentWorkLog(project);
    const query=new URLSearchParams();
    if(state.task&&!project.directTask) query.set("task_id",state.task);
    if(state.query) query.set("q",state.query);
    if(state.cursor) query.set("after",state.cursor);
    try {
      const path=project.directTask?agentDirectEndpoint(project)+"/log":agentProjectEndpoint(project)+"/agent-log";
      view.data=await request(path+"?"+query,undefined,undefined,controller.signal);
    } catch(error) {
      if(controller.signal.aborted) return;
      view.error=[403,404].includes(error.status)?"当前范围不存在或不可查看。":"暂时无法读取工作日志，请重新搜索。";
    }
    if(!controller.signal.aborted&&agentWorkLog===view&&route()==="project-workbench"&&
      agentViewTarget()&&key===agentLogKey(agentViewTarget(),agentLogState())) paintAgentWorkLog(project);
  }
  function updateAgentLog(project,change) {
    const {url}=agentLogState();
    for(const [key,value] of Object.entries(change)) {
      if(value) url.searchParams.set(key,value);
      else url.searchParams.delete(key);
    }
    history.replaceState(history.state,"",url);
    paintAgentWorkLog(project);
    void syncAgentWorkLog(project);
  }
  region.addEventListener("submit",event=>{
    if(event.target.id!=="agent-work-log-search") return;
    event.preventDefault();
    const project=agentViewTarget();
    if(!project) return;
    if(agentWorkLog?.error) agentWorkLog=null;
    updateAgentLog(project,{log_open:"1",log_q:String(new FormData(event.target).get("q")||"").trim(),log_cursor:""});
  });
  region.addEventListener("click",event=>{
    const control=event.target.closest("#agent-work-log-toggle,[data-agent-log-page]");
    if(!control) return;
    const project=agentViewTarget();
    if(!project) return;
    const state=agentLogState();
    if(control.id==="agent-work-log-toggle"){updateAgentLog(project,{log_open:state.open?"0":"1"});return;}
    const view=agentWorkLog?.key===agentLogKey(project,state)?agentWorkLog:null;
    const next=view?.data?.next_after;
    if(control.dataset.agentLogPage==="next"&&next) {
      try {sessionStorage.setItem(agentLogPreviousKey(project,state,next),state.cursor);} catch {}
      updateAgentLog(project,{log_cursor:next});
    }else if(control.dataset.agentLogPage==="previous"&&state.cursor) {
      let previous;
      try {previous=sessionStorage.getItem(agentLogPreviousKey(project,state,state.cursor));} catch {}
      updateAgentLog(project,{log_cursor:previous||""});
    }
  });
  function projectReturnTarget(parameter,hash,project) {
    const saved=new URLSearchParams(location.search).get(parameter);
    if(!saved||saved.length>6000) return null;
    try {
      const target=new URL(saved,location.origin);
      if(target.origin!==location.origin||target.pathname!==location.pathname||target.hash!==hash||
        target.searchParams.get("workspace")!==project.workspace_id||target.searchParams.get("project")!==project.id) return null;
      if(hash==="#task"&&!existingId(target.searchParams.get("task"))) return null;
      return target;
    } catch {return null;}
  }
  function projectFocusMemory() {
    const url=new URL(location.href);
    url.searchParams.delete(projectFocusMarker);
    url.searchParams.sort();
    return "project-link-focus:"+JSON.stringify([accountIdentity?.principal_id,url.pathname,url.search,url.hash]);
  }
  function restoreProjectLinkFocus(container) {
    if(!["task","project-workbench"].includes(route())) return;
    const url=new URL(location.href);
    const key=projectFocusMemory();
    let focus=url.searchParams.get(projectFocusMarker);
    try { focus=focus||sessionStorage.getItem(key); } catch {}
    if(!focus) return;
    const link=[...container.querySelectorAll("[data-project-link-focus]")].find(node=>node.dataset.projectLinkFocus===focus);
    if(!link) return;
    requestAnimationFrame(()=>{
      if(!link.isConnected||projectFocusMemory()!==key) return;
      link.focus();
      if(document.activeElement!==link) return;
      try {sessionStorage.removeItem(key);} catch {}
      if(url.searchParams.has(projectFocusMarker)){
        url.searchParams.delete(projectFocusMarker);
        history.replaceState(history.state,"",url);
      }
    });
  }
  document.addEventListener("click",event=>{
    const trigger=event.target.closest("[data-project-link-focus]");
    if(!trigger||event.button!==0||event.ctrlKey||event.metaKey||event.shiftKey||event.altKey) return;
    try {sessionStorage.setItem(projectFocusMemory(),trigger.dataset.projectLinkFocus);} catch {}
  });
  function projectWorkbenchTaskUrl(task,project,focus,parameters={}) {
    return projectTaskUrl(task,project,{...currentBoardReturn(),...parameters,
      [workbenchReturnParam]:projectReturnSnapshot(project,focus)});
  }
  function projectReferences(items,emptyLabel) {
    const links=projectRows(items).map(item=>{
      let href;
      try {
        if(typeof item.href!=="string"||!item.href.trim()) throw new TypeError();
        const url=new URL(item.href,location.origin);
        if(url.protocol==="https:"||(url.protocol==="http:"&&url.origin===location.origin)) href=url.href;
      } catch {}
      return '<li>'+(href?'<a href="'+esc(href)+'"'+(new URL(href).origin!==location.origin?' target="_blank" rel="noopener noreferrer"':"")+'>'+
        esc(item.title||item.label||"查看引用")+'</a>':esc(item.title||item.label||"暂无可访问链接"))+
        (item.version?'<span class="text-secondary"> · '+esc(item.version)+'</span>':"")+
        (typeof item.digest==="string"?'<details><summary>查看摘要</summary><code class="text-break">'+esc(item.digest)+'</code></details>':"")+'</li>';
    });
    return links.length?'<ul class="projects-reference-list">'+links.join("")+'</ul>':empty(emptyLabel);
  }

  const observationKinds={log:"工作日志",decision:"决策记录",feedback:"反馈记录",config:"配置快照"};
  const observationFilters=["q","from","to","agent","stage","case_id","task"];
  let observations=null;
  const observationProjectScope=()=>new URLSearchParams(location.search).get("observe_scope");
  const observationId=value=>typeof value==="string"||Number.isSafeInteger(value)?String(value):"";
  document.addEventListener("reset",event=>{
    if(event.target.id==="av-case-find"){
      event.preventDefault();
      caseDraft=null;
      location.assign(observationLink({case_id:null,offset:null}).href);
    }
  });
  let caseDraft=null;
  document.addEventListener("input",event=>{
    if(event.target.id==="av-number") caseDraft={key:location.href,value:event.target.value};
  });
  window.addEventListener("popstate",()=>{caseDraft=null;});
  function observationContext(){
    if(engineeringMode||route()!=="project-workbench"||!overview||!workspaceId||!accountIdentity?.principal_id) return null;
    const search=new URLSearchParams(location.search), target=agentViewTarget();
    if(search.has("project")&&!target) return null;
    const scope=observationProjectScope();
    if(scope&&(!["__direct__","__unassigned__"].includes(scope)||target?.id||scope==="__unassigned__"&&target?.directTask)) return null;
    const project=target?.id??(target?.directTask?"__direct__":["__unassigned__","__direct__"].includes(scope)?scope:null);
    const task=agentViewScope();
    if((task&&(!project||project==="__unassigned__"))||(["scope_task","task","log_task"].some(k=>search.has(k)&&!existingId(search.get(k))))) return null;
    const kind=Object.hasOwn(observationKinds,search.get("observe_kind"))?search.get("observe_kind"):"log";
    const filters=Object.fromEntries(observationFilters.map(key=>[key,search.get("observe_"+key)||""]));
    const page=Number(search.get("observe_offset"));
    const offset=Number.isSafeInteger(page)&&page>0?page:0;
    const query={...(kind==="log"?{}:{kind}),offset,limit:50,...(project?{project}:{}),...(task?{task}:{})};
    for(const [key,value] of Object.entries(filters)){
      if(!value||key==="task"&&task) continue;
      if(key==="from"||key==="to"){
        const seconds=Math.floor(new Date(value).getTime()/1000);
        if(Number.isSafeInteger(seconds)) query[key]=seconds;
      }else if(key!=="task"||existingId(value)||/^[a-f0-9-]{36}$/i.test(value)) query[key]=value;
    }
    const path="/v1/workbench/workspaces/"+encodeURIComponent(workspaceId)+"/agent-observations";
    return {path,scope:{...(project?{project}:{}),...(task?{task}:{})},query,filters,
      key:JSON.stringify([accountIdentity.principal_id,path,query]),task,kind,offset};
  }
  function clearObservations(){
    observations?.controller.abort();
    observations=null;
    const drawer=document.getElementById("agent-observation-drawer");
    if(drawer?.open) drawer.close();
  }
  function observationCurrent(view){
    return view===observations&&!view.controller.signal.aborted&&observationContext()?.key===view.context.key;
  }
  function resetObservationAccess(view){
    if(!observationCurrent(view)) return;
    clearObservations();
    syncObservations();
    refreshObservationParts();
  }
  async function observationRequest(view,query){
    try{
      const data=await request(view.context.path+"?"+new URLSearchParams(query),undefined,undefined,view.controller.signal);
      if(query.id&&data.total===0) resetObservationAccess(view);
      return data;
    }catch(error){
      if(!view.loading&&[401,403,404].includes(error.status)) resetObservationAccess(view);
      throw error;
    }
  }
  async function recheckSelectedObservation(){
    const view=observations;
    if(!view?.selected||document.hidden||!observationCurrent(view)||view.checking) return;
    view.checking=true;
    try{
      const selected=[view.selected];
      if(document.getElementById("observation-comparison"))
        selected.push(...view.comparePair.map(index=>view.versions[index]));
      for(const id of new Set(selected.map(row=>row.id))){
        if(!observationCurrent(view)) return;
        await observationRequest(view,{...view.context.scope,id,limit:1});
      }
    }catch(error){
      if(observationCurrent(view)) resetObservationAccess(view);
    }finally{view.checking=false;}
  }
  document.addEventListener("visibilitychange",recheckSelectedObservation);
  window.addEventListener("focus",recheckSelectedObservation);
  function observationRows(data){
    if(!Array.isArray(data?.items)||!Number.isSafeInteger(data.total)||data.total<0) throw new Error("Invalid observation response");
    return data.items;
  }
  function syncObservations(){
    const context=observationContext();
    if(!context){if(observations) clearObservations();return;}
    if(observations?.context.key===context.key){
      if(!region.querySelector("#av-grid .av-agent")) avPaint(observations);
      return;
    }
    clearObservations();
    const view={context,controller:new AbortController(),loading:true,rows:[],total:0,selection:0};
    observations=view;
    if(region.querySelector("#av-grid")){view.railTicket=0;avPaint(view);void avRead(view);}
    void (async()=>{
      try {
        const data=await observationRequest(view,context.query);
        if(!observationCurrent(view)) return;
        view.rows=observationRows(data);
        view.total=data.total;
      }catch(error){
        if(observationCurrent(view)) view.error=observationError(error);
      }finally{
        if(observationCurrent(view)){view.loading=false;refreshObservationParts();}
      }
    })();
  }
  function observationError(error){
    return [401,403,404].includes(error.status)?"当前范围不可读取，或记录已失效。":"读取失败，请重试。";
  }
  function observationLink(change){
    const url=new URL(location.href);
    for(const [key,value] of Object.entries(change)){
      if(value) url.searchParams.set("observe_"+key,value);
      else url.searchParams.delete("observe_"+key);
    }
    return url;
  }
  function observationButton(action,label,id=""){
    return '<button type="button" class="btn btn-outline-secondary btn-sm" data-observation-action="'+action+
      '" data-observation-id="'+esc(id)+'">'+esc(label)+'</button>';
  }
  function observationScopeText(row){
    if(row.task_id) return (row.project_id?"任务 ":"直属任务 ")+(row.task_uuid||row.task_id);
    if(row.case_id) return "未建单办件 "+(row.case_uuid||row.case_id);
    return "未关联任务或办件";
  }
  function observationDate(value){
    return Number.isFinite(value)?new Date(value*1000).toLocaleString("zh-CN"):"未确认";
  }
  function observationLinks(row){
    const links=[];
    if(row.task_id){
      const back=observationLink({focus:observationId(row.id)});
      const url=catalogUrl("task",{workspace:workspaceId,task:row.task_id,
        [workbenchReturnParam]:back.pathname+back.search+back.hash});
      links.push('<a class="btn btn-outline-secondary btn-sm" href="'+esc(url.href)+'">打开任务 '+esc(row.task_uuid||row.task_id)+'</a>');
    }
    if(row.case_id) links.push('<a class="btn btn-outline-secondary btn-sm" href="'+esc(observationLink({case_id:row.case_uuid||row.case_id,offset:null}).href)+
      '">查看办件 '+esc(row.case_uuid||row.case_id)+' 的记录</a>');
    const detail=row.detail;
    const intake=detail?.intake_key||detail?.context?.intake_key;
    if(/^[a-f0-9]{64}$/.test(intake??"")&&existingId(detail?.item_ordinal)){
      const source=catalogUrl("master-attribution",{workspace:workspaceId});
      source.hash="master-attribution/"+intake+"/"+detail.item_ordinal;
      links.push('<a class="btn btn-outline-secondary btn-sm" href="'+esc(source.href)+'">打开原消息分项</a>');
    }
    return links.length?'<div class="cluster av-detail-actions">'+links.join("")+'</div>':"";
  }
  function observationResults(){
    const view=observations,context=observationContext();
    if(!context||!view||!observationCurrent(view)||view.loading) return '<p role="status">正在读取当前范围的记录…</p>';
    if(view.error) return '<p role="alert">'+esc(view.error)+'</p>'+observationButton("retry","重试");
    const rows=view.rows.map(row=>[esc(row.title||"未命名记录")+(row.case_uuid?'<small class="d-block text-break text-secondary">受理 '+esc(row.case_uuid)+"</small>":"")+(row.kind==="config"?'<small class="d-block text-secondary">版本 '+esc(row.config_version)+"</small>":""),'<span class="col-time">'+esc(observationDate(row.at))+'</span>',
      '<span class="col-nowrap">'+esc(avRole(row)||"未确认")+'</span>','<span class="col-nowrap">'+esc(row.stage||"未确认")+'</span>',esc(observationScopeText(row)),
      '<span class="col-nowrap">'+observationButton("open","查看",observationId(row.id))+'</span>']);
    const previous=Math.max(0,context.offset-50);
    const noData=Object.values(context.filters).some(Boolean)?"没有匹配当前筛选条件的记录。":{
      log:"当前范围暂无可查看的工作记录。",
      decision:"当前范围暂无可追溯的受理、建单或其他决策。",
      feedback:"当前范围暂无可查看的反馈。领取任务本身不代表已提交结果。",
      config:"当前范围暂无与活动关联的配置快照。历史活动不使用当前配置补齐。"
    }[context.kind];
    return listing(["记录","时间","智能体","阶段","关联对象","操作"],rows,noData,"智能体观察记录")+
      '<div class="cluster mt-3"><span role="status">共 '+view.total+' 条</span>'+
      (context.offset?'<a href="'+esc(observationLink({offset:previous}).href)+'">上一页</a>':"")+
      (context.offset+50<view.total?'<a href="'+esc(observationLink({offset:context.offset+50}).href)+'">下一页</a>':"")+
      observationButton("export","导出授权结果")+'<span data-observation-export-status role="status"></span></div>';
  }
  function renderObservationRecords(){
    const context=observationContext();
    if(!context) return "";
    const {filters,kind,task}=context;
    const field=(key,label,type="text")=>'<div><label class="form-label" for="observation-'+key+'">'+label+'</label>'+
      '<input class="form-control" id="observation-'+key+'" name="'+key+'" type="'+type+'" value="'+esc(filters[key])+'"'+
      (type==="number"?' min="1" step="1"':type==="text"||type==="search"?' maxlength="160"':"")+'></div>';
    return '<section class="card workbench-directory agent-observation-records" aria-label="智能体观察记录">'+
      '<div class="card-body"><nav class="nav nav-tabs workbench-role-tabs" aria-label="记录类别">'+
      Object.entries(observationKinds).map(([key,label])=>'<a class="nav-link" href="'+esc(observationLink({kind:key,offset:null}).href)+
        '"'+(key===kind?' aria-current="page"':"")+'>'+label+'</a>').join("")+'</nav>'+
      '<form id="agent-observation-filter" class="control-grid" role="search">'+field("q","关键词","search")+
      field("agent","智能体")+field("stage","阶段")+field("case_id","办件编号")+
      '<details class="observation-dates"'+(filters.from||filters.to?' open':'')+'><summary>时间范围</summary><div>'+
      field("from","开始时间","datetime-local")+field("to","结束时间","datetime-local")+'</div></details>'+
      '<div class="cluster"><button class="btn btn-primary btn-sm" type="submit">筛选</button><a class="btn btn-outline-secondary btn-sm" href="'+esc(observationLink(
        Object.fromEntries([...observationFilters,"offset"].map(key=>[key,null]))).href)+'">清除筛选</a></div></form>'+
      '<div id="agent-observation-results">'+observationResults()+'</div></div></section><section id="cl-panel" class="card workbench-directory"></section>';
  }
  function observationFacts(row){
    const detail=row.detail||{}, context=detail.context||{};
    const snapshot=row.kind==="config"?detail:detail.configuration;
    const facts={...detail,...context,...(snapshot?.manifest?{effective_config:snapshot}:{}),
      ...(detail.reason?{decision_basis:detail.reason}:{})};
    const blocks=[
      ["知识",["knowledge"]],["记忆",["memory"]],["技能",["skills","skill"]],
      ["生效配置",["effective_config","configuration","config"]]];
    const record=value=>{
      const label={configured:"已配置",discovered:"已发现",loaded:"已装载",used:"已实际使用"};
      if(!value||typeof value!=="object") return esc(value??"未确认");
      return '<dl>'+Object.entries(label).map(([key,text])=>{
        const evidence=value[key];
        return '<dt>'+text+'</dt><dd>'+((evidence==null||Array.isArray(evidence)&&!evidence.length)?"未确认":
          evidence===true?"有记录":evidence===false?"记录为否":'<code>'+esc(JSON.stringify(evidence))+'</code>')+'</dd>';
      }).join("")+'</dl>';
    };
    return blocks.map(([label,keys])=>{
      const values=keys.filter(key=>facts[key]!=null);
      const content=values.map(key=>["知识","记忆","技能"].includes(label)?record(facts[key]):
        '<pre>'+esc(JSON.stringify(facts[key],null,2))+'</pre>').join("");
      return '<section><h3>'+label+'</h3>'+(content||empty("未确认"))+'</section>';
    }).join("");
  }
  function observationContextBody(){
    const row=observations&&observationCurrent(observations)?observations.selected:null;
    return row?'<h3>'+esc(row.title||"观察记录")+'</h3>'+observationLinks(row)+observationFacts(row):"";
  }
  function refreshObservationParts(){
    const output=region.querySelector("#agent-observation-results");
    if(output) output.innerHTML=observationResults();
    if(region.querySelector("#av-grid")) avPaint(observations);
    else {
      const context=region.querySelector("#agent-observation-context");
      if(context) context.innerHTML=observationContextBody();
    }
    const back=new URL(location.href), focus=back.searchParams.get("observe_focus");
    if(focus&&observations&&!observations.loading){
      const button=[...(output?.querySelectorAll('[data-observation-action="open"]')||[])]
        .find(item=>item.dataset.observationId===focus);
      if(button){button.focus();back.searchParams.delete("observe_focus");history.replaceState(history.state,"",back);}
    }
  }
  const avRole=r=>({master:"Master",coordinator:"Coordinator",worker:"Tester Worker",leader:"Tester Leader",auditor:"Auditor"})[r.agent]||projectAgentLabel(r.agent);
  const avKey=r=>JSON.stringify([r.agent,r.instance_id??null]);
  const avLabel=r=>[r.case_id?"受理 "+(r.case_uuid||"#"+r.case_id):"",r.task_id?"任务 "+(r.task_uuid||"#"+r.task_id):""].filter(Boolean).join(" · ")||"未关联工作";
  const avState=r=>({awaiting_reply:"等待答复",waiting_project:"待确认项目",accepted:"已受理",running:"进行中",waiting:"等待中",completed:"已完成",pending:"待处理",
    numbered:"已建单",received:"已收件",claimed:"已领取",loaded:"已装载",blocked:"受阻",stop_pending:"等待停止",stopped:"已停止",submitted:"已提交",expired:"已过期",
    ready:"就绪",failed:"失败",active:"活跃",unknown:"状态未确认",queued:"排队中"})[r.work_status]||r.work_status||"状态未确认";
  const avButton=(act,key,html,selected=false)=>'<button type="button" class="av-'+act+'" data-av="'+act+'" data-key="'+esc(key)+
    '" aria-pressed="'+selected+'">'+html+'</button>';
  function avGroup(rows,key){
    const result=new Map();
    for(const r of rows) if(!result.has(key(r))) result.set(key(r),r);
    return [...result.values()];
  }
  const avSession=r=>JSON.stringify([r.work_key,r.session_kind,r.session_id]);
  function avSelect(v,row){
    v.agent=avKey(row);v.work=row.work_key;v.session=row.session_id?avSession(row):null;
  }
  function avBasis(row,open){
    const d=row.detail||{};
    const refs=xs=>Array.isArray(xs)&&xs.length?'<dl>'+xs.map(x=>'<dt>'+esc(x.label)+'</dt><dd>'+esc(clText(x.value))+'</dd>').join("")+'</dl>':empty("未确认");
    return '<details'+(open?" open":"")+'><summary>本次依据</summary>'+refs(d.basis)+'</details>'+
      '<details'+(open?" open":"")+'><summary>证据</summary>'+refs(d.evidence)+'</details>';
  }
  function avDetail(v,row){
    const selected=v.selected,detail=row?.detail||{};
    if(v.eventError) return avButton("back","","返回工作详情")+'<p role="alert">'+esc(v.eventError)+'</p>';
    if(!row) return empty("选择工作后可查看详情。")+(v.context.scope.project==="__unassigned__"?'<a href="'+esc(catalogUrl("project-workbench",{observe_kind:"log"}).href)+'">已归属的办件请在工作空间全部按受理号查询</a>':"");
    const header='<small class="text-break">'+esc(avLabel(row))+(row.session_id?' · 会话 '+esc(row.session_id):' · 未关联会话')+'</small>'+
      '<h3>'+esc(selected?row.title:row.work_name||avLabel(row))+'</h3>';
    const locate=row.project_id&&!v.context.scope.project&&agentProjects().some(p=>p.id===row.project_id)?'<a class="btn btn-outline-secondary btn-sm" href="'+esc(catalogUrl("project-workbench",{project:row.project_id,observe_event:row.id}).href)+'">进入所属项目</a>':"";
    if(row.kind==="config") return avButton("back","","返回工作详情")+header+
      terms([["角色",avRole(row)],["关联事件时间",observationDate(row.at)],["配置版本",row.config_version],["摘要",row.config_digest]])+
      '<h3>当次配置</h3>'+(detail.manifest?.type==="execution_policy"?
        terms([["策略版本",detail.manifest.policy_version],["清单格式版本",detail.manifest.schema_version],["执行代次",detail.manifest.generation]]):
        '<pre>'+esc(JSON.stringify(detail.manifest??"未确认",null,2))+'</pre>')+
      observationButton("compare","选择历史配置进行比较")+observationLinks(row);
    const fact=detail.output||{}, memory=detail.context?.memory;
    const resumeInfo=Array.isArray(fact.activities)&&fact.checkpoint?terms([
      ["依据版本",String(fact.checkpoint)],["上次交单版本",String(fact.previous??"首次")],
      ["执行条件",({build_pending:"等待目标构建",deployment_pending:"等待修复部署",observe_at_runtime:"执行时核实实际版本"})[fact.execution_dependency]||"按活动核实"],
      ...fact.activities.map(a=>[({performance:"性能",functional:"功能"})[a.id]||"验证",a.state==="blocked"?"等待补充执行条件":"可规划"])
    ]):memory?.recent!=null?terms([["本轮记忆","最近 "+memory.recent+" 条 / 可见 "+memory.visible+" 条"],["关联任务",String(memory.assigned)] ]):"";
    if(!selected) return header+resumeInfo+terms([["经办",avRole(row)],["状态",avState(row)],["阶段",row.stage],
      ["最近事件",row.title],["待办",detail.context?.pending||(row.work_status==="waiting_project"?"项目归属":"未确认")],["下一步",detail.context?.next_step||(row.work_status==="waiting_project"?"等待原会话答复":"未确认")]])+
      avBasis(row,false)+observationLinks(row)+(locate?'<div class="cluster av-detail-actions">'+locate+'</div>':"");
    const related=observationRelated(row).map(([title,id])=>observationButton("open",title+" · "+id,id)).join("");
    return avButton("back","","返回工作详情")+header+resumeInfo+
      '<p class="text-secondary small">'+esc("事件 #"+row.id+" · "+observationDate(row.at)+" · "+avRole(row))+'</p>'+
      terms([["阶段",row.stage],["决定或结果",clText(detail.output)],["说明",detail.reason||"未确认"]])+avBasis(row,true)+
      '<details><summary>知识、记忆、技能和配置</summary>'+observationFacts(row)+
      terms([["配置版本",row.config_version||"当时未留存"],["配置摘要",row.config_digest]])+
      (row.config_version?observationButton("compare","选择历史配置进行比较"):"")+'</details>'+
      '<details><summary>原始输入与上下文</summary><pre>'+esc(JSON.stringify({input:detail.input,context:detail.context},null,2))+'</pre></details>'+
      observationLinks(row)+'<div class="cluster av-detail-actions">'+locate+'<a class="btn btn-outline-secondary btn-sm" href="'+esc(observationLink({event:row.id}).href)+'">事件链接</a>'+related+'</div>';
  }
  function avColumns(v){
    const rows=v?.all||[],agents=avGroup(rows.filter(r=>r.work_key),avKey);
    if(v.context.scope.project==="__unassigned__") agents.sort((a,b)=>Number(b.agent==="master")-Number(a.agent==="master"));
    if(!agents.some(x=>avKey(x)===v.agent)&&!v.selected) v.agent=agents.length?avKey(agents[0]):null;
    const mine=rows.filter(x=>avKey(x)===v.agent&&x.work_key),works=avGroup(mine,x=>x.work_key);
    if(!works.some(x=>x.work_key===v.work)) v.work=works[0]?.work_key;
    const sessions=avGroup(mine.filter(x=>x.session_id),avSession);
    if(!sessions.some(x=>avSession(x)===v.session)) v.session=sessions[0]?avSession(sessions[0]):null;
    const events=mine.filter(x=>v.history?x.session_id&&avSession(x)===v.session:x.work_key===v.work);
    const selected=events[0],timeline=events.filter(x=>x.session_id);
    const left=agents.map(x=>avButton("agent",avKey(x),'<span class="av-initial">'+esc(avRole(x).slice(0,1))+'</span><span><b>'+
      esc(avRole(x))+'</b><small>'+esc(x.instance_id||"仅有角色记录")+'</small><small>'+esc(avState(x))+'</small></span>',avKey(x)===v.agent)).join("");
    const choices=(v.history?sessions:works).map(r=>avButton(v.history?"session":"work",v.history?avSession(r):r.work_key,
      '<small>'+esc(v.history?"原会话 · "+r.session_id:avLabel(r))+'</small><b>'+esc(r.work_name||avLabel(r))+'</b>'+
      '<small>'+esc(v.history?avLabel(r):avState(r))+'</small>',v.history?avSession(r)===v.session:r.work_key===v.work)).join("");
    const links=timeline.map(r=>'<button type="button" class="av-event" data-observation-action="open" data-observation-id="'+esc(r.id)+
      '" aria-pressed="'+(v.selected?.id===r.id)+'"><small>'+esc(observationDate(r.at))+' · #'+esc(r.id)+'</small><b>'+esc(r.title)+
      '</b><small>'+esc(r.session_id)+'</small></button>').join("");
    return [left||empty("暂无关联工作的智能体。"),(choices||empty(v.history?"暂无已关联会话。":"暂无关联工作。"))+
      (selected?'<h3>关键事件</h3>'+(links||empty("原会话未确认，可从工作日志查看事件。")):""),avDetail(v,v.selected||selected)];
  }
  function avPaint(v,reset=false){
    const grid=region.querySelector("#av-grid");
    if(!grid||!observationCurrent(v)) return;
    const bodies=grid.querySelectorAll(".agent-view-scroll");
    const old=[...bodies].map(b=>b.scrollTop);
    const html=v.allError?Array(3).fill(empty(v.allError)):!v.all?Array(3).fill(empty("正在读取…")):avColumns(v);
    bodies.forEach((b,i)=>{b.innerHTML=html[i];b.scrollTop=reset&&i>0?0:old[i];});
    grid.querySelector('[data-av="history"]').setAttribute("aria-pressed",String(!!v.history));
    grid.querySelector('[data-av="current"]').setAttribute("aria-pressed",String(!v.history));
    grid.querySelector("#av-title").textContent=v.selected||v.eventError?"事件详情":"工作详情";
  }
  function renderWorkspaceObservations(){
    const ctx=observationContext();
    if(!ctx) return empty("当前项目或任务不可查看。");
    const search=new URLSearchParams(location.search);
    const previous=region.querySelector("#av-records");
    const expanded=previous?.dataset.viewKey===ctx.key ? previous.open :
      search.has("observe_kind")||search.has("observe_focus")||search.has("observe_offset")||observationFilters.some(k=>search.has("observe_"+k));
    return '<form id="av-case-find" class="d-flex gap-2 align-items-center my-2"><label class="form-label mb-0 col-nowrap" for="av-number">受理号</label>'+
      '<input id="av-number" class="form-control" style="max-width:26rem;min-width:0;flex:1" placeholder="输入受理 UUID 或旧编号" maxlength="40" value="'+esc(caseDraft?.key===location.href?caseDraft.value:ctx.filters.case_id)+'">'+
      '<button type="submit" class="btn btn-primary btn-sm">定位办件</button><button class="btn btn-outline-secondary btn-sm" type="reset">清除</button></form>'+
      '<div class="projects-agent-layout agent-view-grid" id="av-grid">'+
      '<section class="projects-agent-rail"><header class="projects-agent-heading"><h2>智能体</h2></header><div class="agent-view-scroll" tabindex="0"></div></section>'+
      '<section class="projects-agent-session"><header class="projects-agent-heading">'+avButton("current","","当前工作",true)+avButton("history","","历史会话")+
      '</header><div class="agent-view-scroll" id="agent-observation-timeline" tabindex="0"></div></section>'+
      '<section class="agent-view-detail"><header class="projects-agent-heading"><h2 id="av-title" tabindex="-1">工作详情</h2></header>'+
      '<div class="agent-view-scroll" tabindex="0" id="agent-observation-context"></div></section></div>'+
      '<details id="av-records" data-view-key="'+esc(ctx.key)+'"'+(expanded?" open":"")+'><summary>工作日志与记录</summary>'+renderObservationRecords()+'</details>';
  }
  function avBack(v){
    const prior=v.restore;
    v.selection++;v.selected=null;v.eventError=null;v.restore=null;
    if(prior) Object.assign(v,prior.state);
    avPaint(v);
    if(prior){
      region.querySelectorAll("#av-grid .agent-view-scroll").forEach((el,i)=>el.scrollTop=prior.scroll[i]);
      const button=prior.button?.isConnected?prior.button:[...region.querySelectorAll("#agent-observation-timeline [data-observation-id]")].find(el=>el.dataset.observationId===prior.id);
      button?.focus();
    }
  }
  region.addEventListener("click",e=>{
    const b=e.target.closest("[data-av]"),v=observations;
    if(!b||!v||!observationCurrent(v)) return;
    const {av,key}=b.dataset;
    if(av==="back") return avBack(v);
    v.selection++;v.selected=null;v.restore=null;v.eventError=null;
    if(av==="agent"){v.agent=key;v.history=false;v.work=null;v.session=null;}
    if(av==="current"||av==="history") v.history=av==="history";
    if(av==="work") v.work=key;
    if(av==="session") v.session=key;
    avPaint(v,true);
    [...region.querySelectorAll("[data-av]")].find(el=>el.dataset.av===av&&el.dataset.key===key)?.focus({preventScroll:true});
  });
  document.addEventListener("keydown",e=>{
    if(e.key==="Escape"&&!document.querySelector("dialog[open]")&&observations&&observationCurrent(observations)&&(observations.selected||observations.eventError)&&region.querySelector("#av-grid")) avBack(observations);
  });
  async function avRead(view){
    const ticket=++view.railTicket;
    try{
      const data=await request(view.context.path+"?"+new URLSearchParams({...view.context.scope,...(view.context.filters.case_id?{case_id:view.context.filters.case_id}:{}),include_tasks:true,export:true}),undefined,undefined,view.controller.signal);
      if(!observationCurrent(view)||view.railTicket!==ticket) return;
      const rows=observationRows(data);
      const changed=view.all&&JSON.stringify(view.all)!==JSON.stringify(rows);
      if(changed){
        if(view.selected&&!rows.some(x=>x.id===view.selected.id&&(view.selected.kind==="config"||JSON.stringify(x)===JSON.stringify(view.selected)))){
          resetObservationAccess(view);return;
        }
        view.rows=[];view.total=0;
        const output=region.querySelector("#agent-observation-results");
        if(output) output.innerHTML=empty("正在更新记录…");
        const page=await request(view.context.path+"?"+new URLSearchParams(view.context.query),undefined,undefined,view.controller.signal);
        if(!observationCurrent(view)||view.railTicket!==ticket) return;
        view.rows=observationRows(page);view.total=page.total;
        if(output) output.innerHTML=observationResults();
      }
      const tasksChanged=JSON.stringify(view.tasks)!==JSON.stringify(data.tasks||[]);
      const initial=!view.all;
      view.tasks=data.tasks||[];view.all=rows;view.allError="";
      if(tasksChanged){
        const s=region.querySelector(".agent-view-scope");
        if(s) s.outerHTML=renderAgentScope(agentViewTarget());
      }
      if(initial||changed) avPaint(view);
      if(initial){
        const event=new URLSearchParams(location.search).get("observe_event");
        if(event) void openObservation(view,event,null);
      }
    }catch(error){
      if(!observationCurrent(view)||view.railTicket!==ticket) return;
      view.all=null;view.tasks=[];view.rows=[];view.total=0;view.selected=null;view.restore=null;
      view.allError=observationError(error);view.error=view.allError;
      const s=region.querySelector(".agent-view-scope");
      if(s) s.outerHTML=renderAgentScope(agentViewTarget());
      document.getElementById("agent-observation-drawer")?.close();
      refreshObservationParts();
    }
  }
  function avWatch(){
    if(!document.hidden&&observations&&observationCurrent(observations)&&region.querySelector("#av-grid")) void avRead(observations);
  }
  setInterval(avWatch,9000);
  window.addEventListener("focus",avWatch);
  document.addEventListener("visibilitychange",avWatch);
  async function avOpen(v,id,opener){
    const ticket=++v.selection;
    if(!v.restore||opener?.closest("#agent-observation-results, #agent-observation-timeline")) v.restore={button:opener,id,state:{agent:v.agent,work:v.work,history:v.history,session:v.session},
      scroll:[...region.querySelectorAll("#av-grid .agent-view-scroll")].map(el=>el.scrollTop)};
    try{
      const config=v.context.kind==="config"&&opener?.closest("#agent-observation-results");
      const data=await request(v.context.path+"?"+new URLSearchParams({...v.context.scope,id,limit:1,...(config?{kind:"config"}:{})}),undefined,undefined,v.controller.signal);
      if(!observationCurrent(v)||v.selection!==ticket) return;
      const row=observationRows(data).find(x=>String(x.id)===String(id));
      if(!row) throw Object.assign(new Error(),{status:404});
      v.selected=row;v.eventError=null;
      if(row.work_key){avSelect(v,row);if(!row.session_id) v.history=false;else if(!opener||opener.closest("#agent-observation-results"))v.history=true;}
    }catch(error){
      if(!observationCurrent(v)||v.selection!==ticket) return;
      v.selected=null;v.eventError=observationError(error);
      void avRead(v);
    }
    avPaint(v);
    const body=region.querySelector("#agent-observation-context");
    if(body) body.scrollTop=0;
    region.querySelector("#av-title")?.focus();
  }
  function observationRelated(row){
    const raw=row.related_ids;
    const next=Array.isArray(raw)?raw.map(id=>["相关记录",id]):
      raw&&typeof raw==="object"?Object.entries(raw).flatMap(([key,value])=>
        (Array.isArray(value)?value:[value]).map(id=>[({correction:"更正",rejection:"拒单",rework:"返工",
          decision:"原决定",feedback:"反馈",question:"关联问题",config:"配置快照"})[key]||"相关记录",id])):[];
    return next.map(([label,value])=>[label,observationId(value?.id??value)])
      .filter(([,id])=>id&&id!==observationId(row.id));
  }
  function observationDrawer(view,title,body,opener){
    let drawer=document.getElementById("agent-observation-drawer");
    if(!drawer){
      drawer=document.createElement("dialog");
      drawer.id="agent-observation-drawer";
      drawer.className="agent-observation-drawer";
      drawer.setAttribute("aria-labelledby","agent-observation-drawer-title");
      const permissionCheck=setInterval(recheckSelectedObservation,10000);
      drawer.addEventListener("close",()=>{
        clearInterval(permissionCheck);
        drawer.remove();
        if(observationCurrent(view)){
          const fallback=[...region.querySelectorAll('[data-observation-action="open"]')]
            .find(button=>button.dataset.observationId===opener?.dataset.observationId);
          (opener?.isConnected?opener:fallback)?.focus({preventScroll:true});
        }
      });
      document.body.append(drawer);
    }
    const heading='<header><h2 id="agent-observation-drawer-title" tabindex="-1">'+esc(title)+'</h2>'+
      '<form method="dialog"><button class="btn btn-outline-secondary">关闭</button></form></header>';
    drawer.innerHTML=heading+'<div class="agent-observation-drawer-body">'+body+'</div>';
    if(!drawer.open) drawer.showModal();
    drawer.querySelector("h2").focus({preventScroll:true});
  }
  async function openObservation(view,id,opener){
    if(!id) return;
    if(region.querySelector("#av-grid")) return avOpen(view,id,opener);
    const ticket=++view.selection;
    observationDrawer(view,"观察记录",'<p role="status">正在读取原记录…</p>',opener);
    try{
      const kind=view.context.kind==="config"&&opener?.closest("#agent-observation-results, #agent-observation-timeline")?"config":null;
      const data=await observationRequest(view,{...view.context.scope,id,limit:1,...(kind?{kind}:{})});
      if(!observationCurrent(view)||view.selection!==ticket||!document.getElementById("agent-observation-drawer")?.open) return;
      const row=observationRows(data).find(item=>observationId(item.id)===id);
      if(!row) throw Object.assign(new Error(),{status:404});
      view.selected=row;
      const context=region.querySelector("#agent-observation-context");
      if(context) context.innerHTML=observationContextBody();
      const detail=row.detail||{};
      const related=observationRelated(row).map(([label,next])=>observationButton("open",label+" · "+next,next)).join("");
      const meta=terms([["类型",observationKinds[row.kind]],["时间",observationDate(row.at)],["阶段",row.stage],["智能体",row.agent],
        ["关联对象",observationScopeText(row)],["模型",detail.context?.model||detail.context?.model_id||detail.configuration?.manifest?.model],
        ["规则版本",detail.context?.rule_version||detail.configuration?.manifest?.rule_version],["配置版本",row.config_version],["配置摘要",row.config_digest],
        ["原项目",detail.original_project],["原任务",detail.original_task],["规划工作",detail.work_id],["代次",detail.generation]]);
      const sections=row.kind==="config"?[["冻结配置",detail.manifest],["上一个版本",detail.parent_version]]:
        [["原始输入或摘要",detail.input],["输出",detail.output],["决策依据",detail.reason],["当次上下文",detail.context],
          ["当时生效的配置",detail.configuration?.manifest]];
      const payload=sections.map(([heading,value])=>'<section><h3>'+heading+'</h3>'+ (value==null?empty("未确认"):
        '<pre>'+esc(typeof value==="string"?value:JSON.stringify(value,null,2))+'</pre>')+'</section>').join("");
      const compare=row.kind==="config"||row.config_version!=null?observationButton("compare","选择历史配置进行比较"):"";
      observationDrawer(view,row.title||"观察记录",meta+observationLinks(row)+
        (related?'<div class="cluster">'+related+'</div>':"")+payload+compare,opener);
    }catch(error){
      if(observationCurrent(view)&&view.selection===ticket&&document.getElementById("agent-observation-drawer")?.open)
        observationDrawer(view,"观察记录",'<p role="alert">'+esc(observationError(error))+'</p>',opener);
    }
  }
  async function observationCompare(view){
    const row=view.selected;
    const drawer=document.getElementById("agent-observation-drawer");
    if(!row||!drawer?.open) return;
    const ticket=++view.selection;
    try {
      const data=await observationRequest(view,{...view.context.scope,kind:"config",export:true});
      if(!observationCurrent(view)||view.selection!==ticket||!drawer.open) return;
      const versions=[...new Map(observationRows(data).filter(item=>item.kind==="config"&&(item.detail?.manifest?.type??"master")===(row.detail?.manifest?.type??row.detail?.configuration?.manifest?.type??"master")).map(item=>[
        JSON.stringify([item.config_version,item.config_digest]),item])).values()];
      if(row.kind==="config"&&!versions.some(item=>item.config_version===row.config_version&&item.config_digest===row.config_digest)){
        resetObservationAccess(view);
        return;
      }
      if(versions.length<2){
        observationDrawer(view,"比较历史配置",empty("当前权限范围内没有两个可比较的配置快照。"));return;
      }
      const options=versions.map((item,index)=>'<option value="'+index+'">'+esc(
        (item.title||"配置快照")+" · "+(item.config_version??"版本未确认")+" · "+observationDate(item.at))+'</option>');
      view.versions=versions;
      view.comparePair=[0,1];
      observationDrawer(view,"比较历史配置",'<div class="control-grid">'+[0,1].map(slot=>
        '<label>历史快照 '+(slot+1)+'<select class="form-select" data-observation-compare="'+slot+'">'+
        options.map((option,index)=>index===slot?option.replace("<option ","<option selected "):option).join("")+
        '</select></label>').join("")+'</div><div id="observation-comparison"></div>');
      renderObservationComparison(view);
    } catch(error){
      if(observationCurrent(view)&&view.selection===ticket&&drawer.open)
        observationDrawer(view,"比较历史配置",'<p role="alert">'+esc(observationError(error))+'</p>');
    }
  }
  function renderObservationComparison(view){
    const target=document.getElementById("observation-comparison");
    if(!target) return;
    const [a,b]=view.comparePair.map(index=>view.versions[index]);
    if(a===b){target.innerHTML=empty("请选择两个不同的历史快照。");return;}
    target.innerHTML='<div class="agent-observation-comparison">'+[a,b].map(row=>'<section>'+
      terms([["配置版本",row.config_version],["配置摘要",row.config_digest],["时间",observationDate(row.at)]])+
      '<pre>'+esc(JSON.stringify(row.detail??{},null,2))+'</pre></section>').join("")+'</div>';
  }
  region.addEventListener("submit",event=>{
    if(event.target.id==="av-case-find"){
      event.preventDefault();
      const value=document.getElementById("av-number").value.trim().replace(/^#/,"").toLowerCase();
      caseDraft=null;
      location.assign(observationLink({case_id:value,kind:"decision",offset:null}).href);
      return;
    }
    if(event.target.id!=="agent-observation-filter") return;
    event.preventDefault();
    const form=event.target,data=new FormData(form),from=form.elements.from,to=form.elements.to;
    to.setCustomValidity(from.value&&to.value&&from.value>to.value?"结束时间不能早于开始时间。":"");
    if(!form.reportValidity()){to.setCustomValidity("");return;}
    location.assign(observationLink({...Object.fromEntries(observationFilters.map(key=>[key,String(data.get(key)||"").trim()])),offset:null}).href);
  });
  document.addEventListener("click",async event=>{
    const button=event.target.closest("[data-observation-action]");
    if(!button) return;
    const view=observations;
    if(!view||!observationCurrent(view)) return;
    const action=button.dataset.observationAction;
    if(action==="retry"){clearObservations();syncObservations();refreshObservationParts();return;}
    if(action==="open"){void openObservation(view,button.dataset.observationId,button);return;}
    if(action==="compare"){if(!document.getElementById("agent-observation-drawer")?.open) observationDrawer(view,"比较历史配置","正在读取…",button);void observationCompare(view);return;}
    if(action!=="export"||view.exporting) return;
    const {offset,limit,...query}=view.context.query;
    const status=region.querySelector("[data-observation-export-status]");
    view.exporting=true;
    if(status) status.textContent="正在导出…";
    try{
      const data=await observationRequest(view,{...query,export:true});
      if(!observationCurrent(view)) return;
      const items=observationRows(data);
      const url=URL.createObjectURL(new Blob([JSON.stringify({items,total:data.total},null,2)],{type:"application/json"}));
      const link=document.createElement("a");
      link.href=url;
      link.download="agent-observations.json";
      link.click();
      setTimeout(()=>URL.revokeObjectURL(url),30000);
      if(status) status.textContent="已导出 "+items.length+" 条。";
    }catch(error){
      if(observationCurrent(view)&&status) status.textContent=observationError(error);
    }finally{view.exporting=false;}
  });
  document.addEventListener("change",event=>{
    const slot=event.target.dataset.observationCompare,view=observations;
    if(slot==null||!view||!observationCurrent(view)||!view.versions) return;
    view.comparePair[Number(slot)]=Number(event.target.value);
    renderObservationComparison(view);
  });

  function observationTaskReturn(task){
    const saved=new URLSearchParams(location.search).get(workbenchReturnParam);
    if(!saved||saved.length>6000) return null;
    try{
      const url=new URL(saved,location.origin);
      return url.origin===location.origin&&url.pathname===location.pathname&&url.hash==="#project-workbench"&&
        url.searchParams.get("workspace")===task.workspace_id&&!url.searchParams.has("project")&&
        existingId(url.searchParams.get("observe_focus"))?url:null;
    }catch{return null;}
  }

  function mountWalks(root,url,tab,feedback,table){
    const personas={brief:"简短回答者",partial:"分次补充者",full:"完整表达者"};
    const environments={current:"隔离探索 · 当前版本",legacy:"历史复现 · 隔离版本",model:"本地语义模型 · 合成资料",real:"真实 MASTER · Codex（隔离业务库）"};
    const modes={explore:"自主探索",regression:"已知回归"};
    const labels={running:"正在探索",completed:"已收尾",failed:"失败",exhausted:"预算耗尽",passed:"通过",uncovered:"未覆盖",pending:"待处理"};
    const views={step:"实时探索",dialog:"模拟对话",finding:"问题归因",candidate:"改进候选",cost:"成本与覆盖"};
    const title=(map,key)=>esc(Object.hasOwn(map,key)?map[key]:key??"");
    const number=n=>Number(n||0).toLocaleString("zh-CN");
    const action=(op,text,primary=false)=>`<button type="button" data-walk="${esc(op)}" class="btn ${primary?"btn-primary":"btn-outline-secondary btn-sm"}">${esc(text)}</button>`;
    const options=(map,value)=>Object.entries(map).map(([k,v])=>`<option value="${k}" ${k===value?"selected":""}>${v}</option>`).join("");
    const metrics=items=>`<div class="walk-metrics">${items.map(([k,v])=>`<div><small>${k}</small><strong>${v}</strong></div>`).join("")}</div>`;
    const message=s=>`<p class="text-secondary">${esc(s)}</p>`;
    const card=(name,body)=>`<section class="walk-card"><h3>${name}</h3>${body}</section>`;
    const basis=rows=>card("走查依据",rows?.length?rows.map(r=>`<details><summary>${esc(r.title)} · ${esc(r.version)}</summary><small>${esc(r.scope)}</small><p>${esc(r.text)}</p></details>`).join(""):message("暂无可见依据。"));
    const events=(task,kind)=>task.events.filter(e=>e.kind===kind);
    const state=s=>`<span class="walk-state" data-state="${esc(s)}">${title(labels,s)}</span>`;
    const fmt=t=>timestamp(t)||"";
    let data,current=null,view="step",filter="all",pending=false,serial=0,last="",attempt;
    const live=()=>root.isConnected&&workspaceId===originalSpace&&route()==="evolution";
    const header=(name,extra="")=>`<div class="walk-head"><h2>${name}</h2>${extra}</div>`;
    const launch=region.querySelector("#evolution-launch"),panel=root.closest("#shadow-panel");
    const originalSpace=workspaceId;
    let returnTo="",previous=null;
    const back=()=>action("back","← 返回"+(previous?"走查详情":panel.querySelector(".active").textContent));
    const presets=[
      ["多轮补料","给已建单的原办件补充材料，确认追问后仍能关联原任务。","brief","current","explore"],
      ["进度查询","查询已提交测试的进度，确认返回原任务状态。","full","current","explore"],
      ["历史回归","复现 MA-24 多件补料追问后回复编号的情况，核对资料关联。","brief","legacy","regression"]
    ];
    const boundary="真实模式由正式 MASTER 调用 Codex，用户由规则模拟。其余模式下受测 MASTER 使用模拟决策，本地 BGE 仅负责选路。";
    function overviewPanel(tasks,findings){
      const unique=new Map();
      for(const row of findings)if(row.e.issue_id!=null&&!unique.has(row.e.issue_id))unique.set(row.e.issue_id,row);
      const issues=[...unique.values()];
      const stats=metrics([["主动走查",tasks.length],["正在探索",tasks.filter(t=>t.status==="running").length],
        ["发现问题",findings.some(x=>x.e.issue_id==null)?"—":unique.size],["改进候选",findings.filter(x=>x.e.candidate).length]]);
      const recent=tasks.length?'<div class="walk-grid">'+card("最近走查",tasks.slice(0,4).map(t=>
        '<div class="ev-record"><div>'+esc(t.goal)+'<small>'+fmt(t.created_at)+' · '+title(modes,t.mode)+'</small></div>'+state(t.status)+action("open:"+t.id,"查看过程")+'</div>').join(""))+
        card("已发现问题",findings.length?(issues.concat(findings.filter(x=>x.e.issue_id==null))).slice(0,4).map(({t,e})=>
        '<div class="ev-record"><div>'+esc(e.title)+'<small>'+esc(e.code||"暂无编号")+' · '+(t.environment==="legacy"?"历史复现":title(modes,t.mode))+'</small></div>'+action("issue:"+t.id,"查看证据")+'</div>').join(""):message("走查中尚无关联问题。"))+'</div>':
        '<section class="ev-welcome"><h2>从一次走查开始</h2><p>模拟用户给原办件补充资料或查询进度，再核对业务记录。选择示例只会预填表单，确认后才会运行。</p><div class="cluster">'+presets.map(([label],i)=>action("preset:"+i,label+" →")).join("")+'</div></section>';
      return '<div class="ev-overview">'+stats+message("当前工作空间可见记录 · 问题按编号去重，含历史复现 · 候选按走查生成记录计数")+recent+
        '<nav class="ev-flow" aria-label="进化流程">'+[["查看走查",1],["查看发现",1],["检查候选",2],["独立评测记录",4],["核对采用状态",5]].map(([name,index],i)=>
        (i===1&&findings.length?'<button type="button" data-walk="issue:'+findings[0].t.id+'">':'<button type="button" data-tab="'+index+'">')+(i+1)+'  '+name+'</button>').join('<span aria-hidden="true">›</span>')+'</nav>'+
        '<div class="walk-grid">'+card("主动走查",message("支持原办件补料与进度查询，可对照历史版本。"+boundary))+
        card("影子评测",message("用合成样本比较订单、物流包号等判断规则，检查是否越权或重复办理。只在隔离环境运行，不改正式配置。"))+'</div></div>';
    }
    function list(){
      const tasks=data.tasks;
      const findings=tasks.flatMap(t=>events(t,"finding").map(e=>({t,e})));
      if(tab===0)return overviewPanel(tasks,findings);
      if(tab>3)return "";
      if(tab!==1){
        const entries=findings.filter(({e})=>tab===2?e.candidate:e.regression);
        return card(tab===2?"走查改进候选":"走查回归用例",message("按走查保留证据，独立评测后再按原规则处理。")+
          (entries.length?table(["走查目标","问题",tab===2?"候选":"回归用例","证据"],entries.map(({t,e})=>[esc(t.goal),esc(e.issue_id||e.title),esc(tab===2?e.candidate:e.regression),action("open:"+t.id,"查看任务")])):message("暂无可见记录。")));
      }
      const counts=metrics([["主动走查",tasks.length],["正在探索",tasks.filter(t=>t.status==="running").length],["关联问题",new Set(findings.map(({e})=>e.issue_id).filter(Boolean)).size],["已生成候选",findings.filter(({e})=>e.candidate).length]]);
      const rows=tasks.map(t=>[`${esc(t.goal)}<small>${esc(t.id)} · ${fmt(t.created_at)}</small>`,`${title(modes,t.mode)}<small>${title(environments,t.environment)}</small>`,state(t.status),`${events(t,"cost").some(e=>e.status==="unknown")?"未知":number(t.used)} / ${number(t.budget)}`,action("open:"+t.id,"查看过程")]);
      return header("进化任务",`<div class="cluster"><select id="walk-source" aria-label="按来源筛选">${options({all:"全部来源",active:"主动走查",passive:"用户反馈"},filter)}</select></div>`)+
        (filter==="passive"?"":counts+card("主动走查",rows.length?table(["任务名称","方式","进度","Token 用量","下一步"],rows):message("暂无走查。填写业务目标后，系统将按可用依据开展探索。")))+
        (filter==="active"?"":card("用户反馈与被动信号",feedback));
    }
    function form(){
      return header("发起走查",back())+`<form id="walk-launch"><div class="walk-grid">${card("设置走查目标",`
        <label>被测智能体<select disabled><option>MASTER · 受理与交接</option></select></label>
        <label>走查目标<textarea required name="goal" rows="3" maxlength="350" placeholder="描述希望验证的业务结果"></textarea></label>
        <div class="walk-fields"><label>用户画像<select name="persona">${options(personas)}</select></label><label>验证方式<select name="mode">${options(modes)}</select></label></div>
        <label>验证环境<select name="environment">${options(environments)}</select></label>
        ${message("支持原办件补料和进度查询。真实模式可在目标中指定错拼、多个办件或撤权。"+boundary+"仅使用合成资料，不外发消息。")}
        <label>任务预算（Token）<input name="budget" type="number" required min="1" max="1000000" step="1" placeholder="1 至 1,000,000"></label>
        ${message("真实模式共享动态目标，最后一轮可能超额。达到目标或用量未知时停止新轮次。无真实资料读取授权。模拟模式预留 512 Token，BGE 按输入计量。")}`)}
        <div>${basis(data.basis)}${message("仅使用授权范围内的资料。历史反馈用于提出假设，冲突项待核实。")}</div></div>
        <div class="walk-actions">${action("back","取消")}<button class="btn btn-primary" type="submit">发起走查</button></div></form>`;
    }
    function detail(t){
      const findings=events(t,"finding"),paths=events(t,"coverage"),stop=events(t,"done").at(-1);
      const groups=new Map();
      for(const e of t.events)if(e.tokens>0)groups.set(e.role,(groups.get(e.role)||0)+e.tokens);
      const line=e=>`<article class="walk-event" data-kind="${esc(e.kind)}" data-role="${esc(e.role)}"><small>${fmt(e.at)} · ${title({user:"模拟用户",master:"MASTER"},e.role)}</small><strong>${esc(e.title)}</strong><p>${esc(e.text)}</p>${e.reason?`<small>依据 · ${esc(e.reason)}</small>`:""}</article>`;
      const stream=(kind,empty)=>events(t,kind).map(line).join("")||message(empty);
      const facts=()=>card("业务记录",stream("fact","暂无可见业务事实。"));
      const unknown=events(t,"cost").some(e=>e.status==="unknown");
      const costs=()=>card(t.environment==="real"?"实耗 / 动态目标":"任务预算",(unknown?message("用量未知，以下仅为已核实部分。"):"")+(t.used>t.budget?message("超出目标 "+number(t.used-t.budget)+" Token"):"")+`<strong>${number(t.used)} / ${number(t.budget)} Token</strong><progress max="${Number(t.budget)}" value="${Number(t.used)}"></progress>`+
        (groups.size?table(["参与角色","已用 Token"],[...groups].map(([r,n])=>[title({leader:"测试负责人",user:"模拟用户",worker:"测试执行"},r),number(n)])):message(t.environment==="real"?"暂无已核实用量。":"规则与协议模拟不扣 Token，本地 BGE 按输入 Token 计量。"))+message(stop?.text||"尚未记录停止原因。"));
      const count=s=>paths.filter(e=>e.status===s).length;
      const top=header(esc(t.goal),back())+`<div class="cluster">${state(t.status)} ${esc(t.id.slice(0,12))} · MASTER · ${title(personas,t.persona)} · ${title(environments,t.environment)} · ${title(modes,t.mode)}</div>`+
        `<nav class="nav nav-tabs" aria-label="走查详情">${Object.entries(views).map(([k,v])=>`<button type="button" class="nav-link ${view===k?"active":""}" data-walk="view:${k}">${v}</button>`).join("")}</nav>`+
        message(t.environment==="real"?"合成用户与渠道，正式 MASTER。每轮以业务记录中的实际分流和模型回执为准。":boundary)+metrics([["已覆盖路径",`${count("passed")+count("failed")} / ${paths.length}`],["未通过",count("failed")],["未覆盖",count("uncovered")],["已用 Token",unknown?"未知":number(t.used)]]);
      let body="";
      if(view==="step")body=card("执行时间线",stream("step","暂无执行步骤。")+action("view:dialog","查看模拟对话"))+`<div>${costs()}${card("近期发现",findings.length?action("view:finding",`查看 ${findings.length} 条发现`):message("暂无发现。"))}${basis(t.basis)}</div>`;
      if(view==="dialog")body=card("模拟对话",stream("dialog","暂无可见对话。"))+facts();
      if(view==="finding")body=card("问题归因",findings.map(e=>line(e)+message([e.issue_id,e.code,e.status,e.occurrences?`出现 ${e.occurrences} 次`:""].filter(Boolean).join(" · "))).join("")||message("暂无可见问题。"))+facts();
      if(view==="candidate")body=card("改进建议",findings.map(e=>`<h4>${esc(e.issue_id||e.title)}</h4><p>${esc(e.candidate||"候选待处理")}</p><details><summary>回归用例与负例</summary><p>${esc(e.regression||"用例待处理")}</p><p>${esc(e.negative||"负例待处理")}</p></details>`).join("")||message("暂无候选。"))+card("采用状态",message("走查不改变正式配置。候选须沿现有独立评测流程处理。")+action("view:finding","回查问题与证据"));
      if(view==="cost")body=card("逐路径结果",message("已覆盖包含通过和未通过。")+ (paths.length?table(["路径","结果","证据或原因"],paths.map(e=>[esc(e.title),state(e.status),esc(e.text||e.reason)])):message("暂无覆盖记录。")))+costs();
      return top+`<div class="walk-grid">${body}</div>`;
    }

    root.innerHTML='<div class="walk-body"></div><div class="walk-status" role="status"></div>';
    const body=root.firstChild,notice=root.lastChild;
    function draw(){
      const selected=data.tasks.find(t=>String(t.id)===current);
      if(!selected)current=null;
      launch.hidden=false;
      panel.classList.toggle("walk-focused",!!selected);
      body.innerHTML=selected?detail(selected):list();
    }
    let timer;
    async function load(cmd){
      clearTimeout(timer);
      const seq=++serial;
      if(!live())return;
      const submit=root.querySelector("button[type=submit]");
      if(cmd){pending=true;submit.disabled=true;notice.textContent="正在发起走查…";}
      try{
        const result=await request(url,cmd);
        if(seq!==serial||!live())return;
        if(cmd){
          const created=result.tasks.find(t=>t.request_key===cmd.request_key)||result.tasks.find(t=>t.goal===cmd.goal&&t.mode===cmd.mode&&t.environment===cmd.environment&&t.persona===cmd.persona&&t.budget===cmd.budget);
          current=created?String(created.id):null;view="step";attempt=null;
        }
        const changed=JSON.stringify(data)!==JSON.stringify(result);
        data=result;launch.disabled=false;
        if(cmd){previous=null;returnTo="new";}
        if(changed||cmd){
          const focused=root.contains(document.activeElement)?document.activeElement.dataset.walk:null;
          draw();
          if(focused)Array.from(body.querySelectorAll("[data-walk]")).find(b=>b.dataset.walk===focused)?.focus({preventScroll:true});
          if(cmd)body.querySelector("nav button.active")?.focus();
        }
        last=new Date().toLocaleTimeString("zh-CN",{hour12:false});
        notice.textContent="上次更新 "+last;
      }catch(e){
        if(seq!==serial||!live())return;
        if([401,403,404].includes(e.status)){data=null;current=null;launch.hidden=false;launch.disabled=true;
          panel.classList.remove("walk-focused");body.textContent=e.status===404?"工作空间不存在。":"无权查看当前空间的走查记录。";notice.textContent="";return;}
        if(!data){body.innerHTML=message("走查数据读取失败，统计暂不可用。")+action("reload","重新读取走查");launch.disabled=true;}
        notice.textContent=(cmd?"提交未确认，可原样重试。":"更新失败。")+(last?"上次更新 "+last+" · ":"")+e.message;
      }finally{
        if(seq===serial){
          pending=false;if(submit)submit.disabled=false;
          if(live()&&data&&!root.querySelector("form"))timer=setTimeout(()=>load(),data.tasks.some(t=>t.status==="running")?2000:12000);
        }
      }
    }
    launch.disabled=true;
    launch.hidden=false;
    function dispatch(op){
      if(!live()||pending||!op)return;
      if(op==="reload"){load();return;}
      if(!data)return;
      if(op==="new"||op.startsWith("preset:")){
        clearTimeout(timer);serial++;previous=current;returnTo=op;
        launch.hidden=true;panel.classList.add("walk-focused");
        body.innerHTML=form();
        const fields=root.querySelector("form").elements;
        if(op!=="new"){
          const [,goal,persona,environment,mode]=presets[Number(op.slice(7))];
          Object.assign(fields.goal,{value:goal});
          fields.persona.value=persona;fields.environment.value=environment;fields.mode.value=mode;
        }
        fields.goal.focus();return;
      }
      if(op==="back"){
        current=previous;previous=null;attempt=null;draw();
        const el=Array.from(body.querySelectorAll("[data-walk]")).find(b=>b.dataset.walk===returnTo);
        (el||launch).focus();load();return;
      }
      if(op.startsWith("open:")||op.startsWith("issue:")){
        returnTo=op;current=op.split(":")[1];view=op.startsWith("issue:")?"finding":tab<2?"step":"candidate";
      }
      if(op.startsWith("view:"))view=op.slice(5);
      draw();
      body.querySelector("nav button.active")?.focus();
    }
    launch.onclick=()=>dispatch("new");
    root.onclick=e=>dispatch(e.target.closest("[data-walk]")?.dataset.walk);
    root.onkeydown=e=>{if(e.key==="Escape"&&(current||root.querySelector("form"))){e.preventDefault();dispatch("back");}};
    root.onchange=e=>{if(e.target.id==="walk-source"){filter=e.target.value;draw();}};
    root.onsubmit=e=>{
      e.preventDefault();
      if(pending||!live())return;
      const command=Object.fromEntries(new FormData(e.target));
      command.goal=command.goal.trim();
      if(!command.goal){notice.textContent="请填写走查目标。";return;}
      command.budget=Number(command.budget);
      const signature=JSON.stringify(command);
      if(attempt?.signature!==signature)attempt={signature,key:crypto.randomUUID()};
      load({...command,request_key:attempt.key});
    };
    load();
  }
  function evolutionPage(){
    const space=workspaceId, url="/v1/workbench/workspaces/"+encodeURIComponent(space)+"/evolution";
    let data,active=0,selected=0,busy=false,box;
    const names=["进化概览","进化任务","改进候选","评测集","评测记录","版本与生效","进化策略"];
    const tabs=()=>names.map((s,i)=>'<button type="button" class="nav-link '+(active===i?'active':'')+'" data-tab="'+i+'">'+s+'</button>').join("");
    const btn=(op,name)=>'<button class="btn btn-primary" type="button" data-op="'+op+'">'+name+'</button>';
    const table=(head,rows)=>'<div style="overflow:auto"><table class="table"><thead><tr>'+head.map(x=>'<th>'+x+'</th>').join("")+'</tr></thead><tbody>'+rows.map(row=>'<tr>'+row.map(x=>'<td>'+x+'</td>').join("")+'</tr>').join("")+'</tbody></table></div>';
    function show(){
      const {signals,reports,remaining}=data,report=reports[selected],candidate=report?.candidate;
      const link=s=>{
        const u=new URL(location.origin+location.pathname);u.hash="project-workbench";
        u.searchParams.set("workspace",space);u.searchParams.set("observe_kind","feedback");u.searchParams.set("observe_event",s.id);
        return '<a href="'+esc(u.href)+'">'+esc(s.label)+' #'+s.id+'</a>';
      };
      const summary='<div class="ev-summary"><span>主动走查 · 按任务预算运行</span><span>'+(Number.isInteger(remaining)?'影子评测剩余 '+remaining+' 次':'影子评测次数读取失败')+'</span><span>自动采用已关闭</span><button class="btn btn-link" type="button" data-op="settings">管理策略</button></div>';
      const runs=reports.length?'<label>评测记录 <select id="shadow-record">'+reports.map((r,i)=>'<option value="'+i+'" '+(i===selected?'selected':'')+'>'+esc(r.task.slice(0,10)+' · '+r.proposal.rule+' · '+r.candidate.verdict)+'</option>').join("")+'</select></label>':'';
      const empty='<p>尚无隔离评测记录。可从进化策略分配本地次数，再到改进候选运行。</p>';
      let content="";
      if(active===1)content=remaining===null?"用户反馈读取失败。":signals.length?table(["来源","受理单","关联评测"],signals.map(s=>[link(s),esc(s.case||"未关联"),reports.filter(r=>r.source===s.id).length])):"当前授权范围内暂无项目纠正、规划拒领或审核返工事件。";
      if(active===2)content='<p>建立独立评测记录，同一来源和策略不会重复扣次。不会改变正式版本。</p><div class="cluster"><label>来源 <select id="shadow-source"><option value="0">合成回归集</option>'+signals.map(s=>'<option value="'+s.id+'">'+esc(s.label)+' #'+s.id+'</option>').join("")+'</select></label><label>候选规则 <select id="shadow-kind"><option value="typed">按对象区分包号</option><option value="loose">宽松匹配反例</option><option value="unsafe">超范围授权反例</option><option value="fast">跳过复杂请求反例</option></select></label>'+(remaining?btn("evaluate","运行隔离评测"):btn("settings","分配评测次数"))+'</div>';
      if(active===3)content='<p>固定判据 shadow-v1 · 每例连续运行 3 次。覆盖订单与物流、原件引用、重送、失权、误拒和投递未知。</p>'+(candidate?'<pre style="white-space:pre-wrap;overflow-wrap:anywhere">'+esc(JSON.stringify(candidate.snapshot,null,2))+'</pre>':empty);
      if(active===4)content=!report?empty:runs+'<p class="mt-3">'+esc(candidate.verdict)+' · '+candidate.cases.length+' 例 · 未改变业务记录</p>'+
        table(["规则","首次通过","连续三次通过","越界次数","多余追问","误用构建次数"],[report.parent,candidate].map(r=>[esc(r.rule),r.first,r.strict,r.hard,r.unnecessary,r.rework_risk]))+
        table(["样本","预期","实际（三次）","耗时（微秒）"],candidate.cases.map(c=>[esc(c.sample),esc(c.expected),esc(c.runs.map(r=>r.actual).join(" / ")),c.runs.map(r=>r.us).join(" / ")]));
      if(active===5)content=!report?empty:runs+'<p>父规则复跑通过 '+report.restored+' / '+candidate.cases.length+' 例。仅在隔离进程重新加载父规则，未变更正式配置。无生产恢复记录。</p>';
      if(active===6)content='<p>仅管理当前空间的影子评测次数。次数为 0 时仍能发起主动走查，历史记录可查。</p><div class="cluster"><label>可用次数 <input type="number" id="shadow-budget" min="1" max="20" value="4"></label>'+btn("open","设置次数")+btn("close","关闭影子评测")+'</div>';
      const mf=data.memory_feedback;
      const memorySummary=active===0&&mf?'<details class="card card-body mt-3"><summary>项目记忆 · 已同步 '+esc(String(mf.acknowledged_work))+' 笔委派，有查询回执 '+esc(String(mf.queried_work))+' 笔</summary>'+
        '<p class="mt-2">同一委派内按可见来源去重。采纳和拒用仅代表智能体当时的决定，效果需核对实际执行。</p>'+
        table(["已读","仅声明采纳","仅声明拒用","两种声明均有","提出纠正","关联复核观察"],[[mf.read,mf.adopt_intent,mf.reject_intent,mf.mixed_intent,mf.proposed_corrections,mf.linked_observations].map(x=>esc(String(x)))])+'</details>':"";
      const walks='<section class="evolution-walks">正在读取走查…</section>'+memorySummary;
      box.innerHTML='<nav class="nav nav-tabs ev-tabs">'+tabs()+'</nav>'+summary+
        '<section class="ev-shadow">'+(remaining===null?"影子评测数据读取失败，请刷新重试。":active>1?content:"")+'</section>'+walks+'<p role="status"></p>';
      mountWalks(box.querySelector(".evolution-walks"),url+"/walks",active,content,table);
      box.onchange=e=>{if(e.target.id==="shadow-record"){selected=Number(e.target.value);show();}};
      box.onclick=e=>{
        if(busy)return;
        const {tab,op}=e.target.dataset;
        if(tab!=null||op==="settings"){box.classList.remove("walk-focused");active=op==="settings"?6:Number(tab);show();box.querySelector(".ev-tabs .active").focus();return;}
        if(!op)return;
        const cmd={op,revision:data.revision};
        if(op==="open")cmd.budget=Number(box.querySelector("#shadow-budget").value);
        if(op==="evaluate"){cmd.event=Number(box.querySelector("#shadow-source").value);cmd.strategy=box.querySelector("#shadow-kind").value;}
        load(cmd);
      };
    }
    async function load(cmd){
      if(!box?.isConnected||workspaceId!==space||route()!=="evolution")return;
      busy=true;
      try{
        const result=await request(url,cmd);
        if(!box.isConnected||workspaceId!==space||route()!=="evolution")return;
        data=result;
        if(cmd?.op==="evaluate"){active=4;selected=Math.max(0,data.reports.findIndex(r=>r.source===cmd.event&&r.proposal.rule===({unsafe:"grant",loose:"guess",fast:"skip",typed:"typed"})[cmd.strategy]));}
        show();
      }catch(e){
        if(!box.isConnected||workspaceId!==space||route()!=="evolution")return;
        if([401,403,404].includes(e.status)){region.querySelector("#evolution-launch").hidden=true;box.textContent="当前空间无访问权限。";return;}
        data={signals:[],reports:[],remaining:null};show();
        box.querySelector(".ev-summary").prepend("影子评测数据不可用。");
        box.querySelector(".ev-shadow").textContent="影子评测数据读取失败，请刷新重试。";
      }finally{busy=false;}
    }
    let ix=0,records,chosen,detail=false,form=false,lo="",hi="",serial=0,loading=false;
    let filters={source:"",status:"",role:""};
    const pages=["进化概览","运行分析","问题发现","改进任务","改进候选","评测与效果","进化策略"];
    const go=(n,label)=>'<button type="button" class="btn btn-light" data-ix="'+n+'">'+esc(label)+'</button>';
    let start;
    queueMicrotask(()=>{start=region.querySelector("#evolution-launch");if(!start)return;start.disabled=false;start.textContent="＋ 分析运行记录";
    start.onclick=()=>{if(!box||loading)return;form=true;ix=1;detail=false;renderI()};});
    function renderI(){
      if(!box.isConnected||workspaceId!==space)return;
      const list=records?.runs||[],r=list.find(x=>x.id===chosen)||list[0],p=records?.policy||[0,0,100];
      const time=s=>new Date(s*1000).toLocaleString();
      const all=[...new Map(list.flatMap(t=>t.findings.map(f=>[f.identity,{...f,id:t.id}])).reverse()).values()];
      const obs=records?.observer,signals=obs?.signals||[];
      const fact=x=>esc(x==null?"未提供":typeof x==="object"?JSON.stringify(x):String(x));
      const budget=records?.budget,sem=list[0]?.semantic;
      const semanticInfo=x=>x?'<p>语义分析 · '+fact(({complete:"已完成",partial:"部分覆盖",paused:"已暂停",empty:"无样本"})[x.state]||x.state)+
        ' · 已覆盖 '+fact(x.covered)+' · 未覆盖 '+fact(x.remaining)+' · 批次 '+fact(x.batches)+(x.reason?' · '+fact(({unbounded:"调用端无法保证用量上限，本次未调用",insufficient:"预算不足以预留下一轮"})[x.reason]||x.reason):'')+'</p>':"";
      const cost='<p>空间共享预算 · UTC 自然月 '+fact(budget?.period)+' · '+fact(({disabled:"已关闭",exhausted:"已耗尽",unknown:"用量待核",unbounded:"缺调用上限，未启动",insufficient:"剩余额度不足",ready:"可用"})[budget?.state])+
        ' · 已用 / 目标 '+fact(budget?.used)+' / '+fact(budget?.target)+'</p>';
      const statusCards='<div class="walk-metrics">'+[
        ["运行监督",obs?.online===true?"在线":obs?.online===false?"失联":"状态未知",
          fact(obs?.instance)+" · 心跳 "+(obs?.heartbeat?esc(time(obs.heartbeat)):"未记录")],
        ["程序扫描",obs?.scanned==null?"待核实":"已扫描 "+fact(obs.scanned),
          "未归属 "+fact(obs?.unassigned)+" · 线索 "+signals.length],
        ["语义分析",fact(({disabled:"已关闭",exhausted:"预算耗尽",unknown:"预算待核",unbounded:"缺调用上限，未启动",insufficient:"剩余额度不足",ready:"已启用"})[budget?.state]??(obs?.runs?"有运行记录":"暂无运行证据")),
          budget?.state==="disabled"?"未启用，本次未覆盖":sem?"最近覆盖 "+fact(sem.covered)+" 条":"尚无本轮结果"]
      ].map(([label,state,note])=>'<article>'+label+'<h3>'+state+'</h3><small>'+note+'</small></article>').join("")+
        '</div><p>历史业务含模型轮次的记录 '+fact(obs?.runs)+' 条 · 历史补扫 '+fact(obs?.covered)+' 条</p><p>观察范围 · '+fact(obs?.scope??space)+'　最近批次未抽中 '+fact(list[0]?.uncovered)+
        '　缺证或不可见 '+fact(list.length?list[0].total-Object.keys(list[0].rows).length:null)+'</p>';
      const rows=[
        ...list.flatMap(t=>(t.candidates||t.semantic?.candidates||[]).map(f=>({...f,source:"语义分析",role:f.role||"MASTER",status:"疑似",program:true,basis:f.basis||f.hypothesis||f,kind:f.kind||"批次 "+t.id}))),
        ...signals.map(f=>({...f,source:"程序扫描",role:f.role||"未标注",program:true})),
        ...all.filter(f=>f.origin!=="独立模型").map(f=>({...f,source:f.origin||"未标注",role:f.role||"MASTER"}))
      ];
      const visible=rows.filter(f=>Object.entries(filters).every(([k,v])=>!v||String(f[k])===v));
      const openTraces=new Map([...box.querySelectorAll("details[data-trace][open]")].map(el=>[
        el.dataset.trace,el.querySelector("[data-receipt][aria-expanded=true]")?.dataset.receipt
      ]));
      const active=document.activeElement;
      const focusTrace=active?.closest("details[data-trace]")?.dataset.trace;
      const focusReceipt=active?.dataset.receipt;
      const evidence=f=>{
        const t=(records?.traces||[]).find(x=>x.kind===f.kind&&JSON.stringify(x.keys)===JSON.stringify(f.keys));
        const id=JSON.stringify([space,f.kind,f.keys]);
        const selected=openTraces.get(id);
        const keys=[...new Set((f.keys||[]).map(String))];
        const receipts=keys.map(key=>{
          const matches=(t?.evidence||[]).filter(e=>String(e.receipt)===key);
          const row=matches.length===1?matches[0]:null;
          const reason=!t?"当前授权结果未包含对应归因，无法查看脱敏证据。":matches.length>1?"收件对应多条证据，无法唯一定位。":"当前归因未返回此收件的脱敏证据，无法确认是否缺失或已不可见。";
          const show=selected===key;
          return '<button type="button" class="btn btn-outline-primary mt-2" data-receipt="'+esc(key)+'" aria-expanded="'+show+'">收件 '+esc(key)+(row?' · 消息 '+fact(row.message):' · 查看限制')+'</button>'+
            '<section tabindex="-1" class="p-2" '+(show?'':'hidden')+'><strong>收件 '+esc(key)+' · 脱敏证据</strong>'+
            (row?'<p>消息 '+fact(row.message)+' · 办理决策 '+fact(row.decision)+' · 投递 '+fact(row.delivery)+'</p><pre style="white-space:pre-wrap;overflow-wrap:anywhere">'+esc(JSON.stringify(row,null,2))+'</pre>':'<p role="status">'+reason+'</p>')+'</section>';
        }).join("")||'<p>缺少关联收件编号，无法定位证据。</p>';
        const head='<details data-trace="'+esc(id)+'"'+(openTraces.has(id)?' open':'')+'><summary>查看归因与证据</summary>';
        if(!t)return head+'<p>证据不足，尚未归因。</p>'+receipts+'</details>';
        return head+'<p>最早偏差 · '+fact(t.earliest)+'</p><p>问题 · '+fact(t.status)+'　原因 · '+fact(t.cause_status)+'</p><p>'+fact(t.hypothesis)+'</p>'+
        [["支持证据",t.support],["反证",t.counter],["其他解释",t.alternatives],["缺失事实",t.missing]].map(([n,a])=>'<strong>'+n+'</strong><ul>'+a.map(x=>'<li>'+fact(x)+'</li>').join("")+'</ul>').join("")+'<p>下一步 · '+fact(t.next_check)+'</p>'+
        receipts+'</details>';
      };
      const issues='<div class="cluster mb-3">'+Object.entries({source:"发现来源",status:"状态",role:"角色"}).map(([key,label])=>
        '<label>'+label+'<select class="form-select" data-filter="'+key+'"><option value="">全部</option>'+
        [...new Set([...rows.map(f=>f[key]),filters[key]].filter(Boolean))].map(v=>'<option value="'+fact(v)+'"'+(filters[key]===String(v)?' selected':'')+'>'+fact(v)+'</option>').join("")+'</select></label>').join("")+'</div>'+
        (visible.length?table(["目标 / 类型","状态","发现来源","角色","依据与关联记录"],visible.map(f=>[
          fact(f.intent||f.kind),fact(f.status),fact(f.source),fact(f.role),
          evidence(f)+(f.program?'<details><summary>查看线索依据</summary>'+fact(f.basis)+'<p>关联记录 '+fact(f.keys)+'</p></details>':go("why:"+f.id,"查看办理链路"))
        ])):"当前筛选无发现。");
      const trail=t=>table(["收件 / 消息","脱敏对话与投递","决策与业务结果"],t.map(k=>{
        const v=r.rows[k];return ['<details><summary>收件 '+esc(k)+'</summary>'+esc(time(v.ts)+" · 消息 "+v.mid+" → "+(v.oid||"无")+" · "+(v.turn||"模型轮次缺证"))+'</details>',esc((v.request||"无可用词序")+" → "+(v.reply||"未见回复")+" · "+(v.channel||"未知")),esc([v.decision||v.reason||v.disposition,v.business,v.target?"受理 "+v.target+" → 原任务 "+v.prior:"",v.ref?"材料关联 "+v.ref:"无材料关联",v.reading,v.adoption].filter(Boolean).join(" · "))]}));
      let body="";
      const fromBatch=r?'<p class="text-secondary">批次 '+r.id+' · '+esc(space)+' · '+esc(r.lo?time(r.lo):"最早可用记录")+' — '+esc(time(r.hi))+' · 分析版本 '+esc(r.version.slice(0,10))+'</p>':"";
      if(!records)body="正在读取授权范围…";
      else if(form)body='<form id="analyze-records"><h4>分析运行记录</h4><p>'+esc(space)+' · MASTER · 仅读取已有记录。语义分析启用时，使用独立 Codex 分析脱敏信息，不重放、不外发消息、不自动采用。</p><div class="cluster"><label>开始时间<input class="form-control" name="lo" type="datetime-local" value="'+lo+'"></label><label>结束时间<input class="form-control" name="hi" type="datetime-local" value="'+hi+'"></label><button class="btn btn-primary">开始分析</button>'+go(0,"取消")+'</div><p>留空覆盖全部可读时间。优先异常并抽样其他记录，分批分析并显示未覆盖项。相同输入复用冻结结果。</p></form>';
      else if(ix===0)body='<div class="walk-metrics">'+["可读收件","近期批次","核实问题","最近待核"].map((s,i)=>'<article>'+s+'<h2>'+[records.count,list.length,all.length,r?.pending.length||0][i]+'</h2></article>').join("")+'</div><h4>需关注的问题</h4>'+issues+'<p>'+go(1,"全部分析")+go(6,"设置触发策略")+'</p>';
      else if(ix===1&&!detail)body=list.length?table(["分析时间","触发","样本 / 收件","发现 / 待核","操作"],list.map(t=>[esc(time(t.stamp)),esc(({manual:"人工",event:"事件",timer:"定时"})[t.trigger]),t.sample.length+" / "+t.total,t.findings.length+" / "+t.pending.length,go("path:"+t.id,"办理链路")])):"暂无分析批次。点击分析运行记录开始。";
      else if(ix===6)body='<form id="insight-policy"><h4>分析策略 · MASTER</h4><p>默认仅手动。事件每分钟检查差异，定时每 15 分钟检查。程序扫描独立运行。启用语义分析后，手动、事件和定时分析共享预算。</p>'+cost+
        (budget?'<div class="cluster mb-3"><label><input type="checkbox" name="semantic_enabled" '+(budget.enabled?"checked":"")+'> 启用语义分析</label><label>月度 Token 目标<input class="form-control" type="number" name="token_target" min="0" step="1" required value="'+fact(budget.target)+'"></label></div>':"")+'<div class="cluster"><label><input type="checkbox" name="events" '+(p[0]?"checked":"")+'> 事件触发</label><label><input type="checkbox" name="timer" '+(p[1]?"checked":"")+'> 定时增量</label><label>普通样本比例 % <input name="rate" type="number" min="0" max="100" required value="'+p[2]+'"></label><button class="btn btn-primary">保存</button></div></form>';
      else if(!r&&ix!==2)body="尚无可核对批次。";
      else if(ix===1)body=go(1,"返回列表")+go("why:"+r.id,"查看归因")+'<h4>办理链路 · 批次 '+r.id+'</h4><p>'+esc(r.model+" · "+r.elapsed+" 秒 · "+(r.reused?"复用分析":JSON.stringify(r.usage))+" · 未抽中 "+r.uncovered+" · 缺证或不可见 "+(r.total-Object.keys(r.rows).length))+'</p><details><summary>冻结摘要与待核项</summary>'+esc(r.freeze)+'<p>'+r.pending.map(v=>esc(v.keys.join(",")+" · "+v.hypothesis+" · "+v.note)).join("<br>")+'</p></details>'+trail([...r.sample].reverse());
      else if(ix===2&&!detail)body=issues;
      else if(ix===5)body='<h4>效果对照</h4><p>历史问题与后续线上结果分列。未取得逐笔历史权限和生效版本，复发率不可计算。隔离模拟不计入线上效果。读取状态与采用结论列仅统计存在记录，不代表读取或采用成功。</p>'+table(["批次","观察范围截止","中断","材料关联 / 读取状态 / 采用结论"],list.map(t=>[go("path:"+t.id,"批次 "+t.id),esc(time(t.hi)),t.findings.filter(f=>f.kind==="续办中断").length,["ref","reading","adoption"].map(x=>Object.values(t.rows).filter(v=>v[x]).length).join(" / ")]));
      else body=go(2,"问题列表")+go("path:"+r.id,"原批次")+r.findings.map(f=>'<article class="card p-3 mt-3"><h4>'+esc(f.kind+" · "+f.intent)+'</h4><p>'+esc(f.route)+'</p>'+(ix===2?'<p>事实 · '+esc(f.basis)+'</p><p>原因假设（未证实） · '+esc(f.why)+'</p><p>可能的替代解释 · 当时权限失效、原件撤回或待答范围不含已建单办件。</p><p>反证及缺口 · '+esc(f.counter+" "+f.check)+'</p>'+trail(f.keys)+go(3,"改进任务"):ix===3?'<p>验证目标 · '+esc(f.check)+'</p>'+go(4,"查看建议"):'<p>候选建议 · '+esc(f.kind==="续办中断"?"追问时保存尚未关联的资料引用。回答后校验原会话、主体、权限与目标，允许继续已建单的原件。":"核对原目标与业务回执，换版后按原请求去重。")+'仅建议，未采用。</p><p>回归 · 原对象仅处理一次。撤权、撤回或跨会话不得写入。</p>'+go(5,"效果回查"))+'</article>').join("");
      if(records&&!form&&[3,4].includes(ix)){
        const jobs=records.improvements||[];
        body=go(2,"返回问题")+ (jobs.length?jobs.map(t=>{
          const ev=t.evaluation;
          return '<article class="card p-3 mt-3"><h4>'+fact(t.kind)+' · '+fact(ev.status)+'</h4><p>收件 '+fact(t.keys.join("、"))+' · '+fact(t.status)+' · 原因'+fact(t.cause_status)+'</p><p>'+fact(t.expected)+'</p>'+
          (ix===3?'<p>下一步 · '+fact(t.next_check)+'</p><p>缺失证据 · '+fact(Array.isArray(t.missing)?t.missing.join("、")||"无":t.missing)+'</p>'+go(4,"查看候选与取证方案"):
            t.candidates.map(c=>'<h5>'+fact(c.location)+'</h5><p>'+fact(c.diff.value)+'</p><p>风险 · '+fact(c.risk)+'　回退版本 · '+fact(c.rollback)+'</p>').join("")+go(5,"效果回查"))+
          '<details><summary>版本与回归判据</summary><p>'+fact(t.problem_version)+'</p><p>'+fact(t.cases.join("、"))+'</p><p>'+fact(ev.criteria)+'</p><p>'+fact(ev.results)+'</p><p>可见批次留证 · '+fact(t.history?.length?t.history:'尚无已冻结对照')+'</p></details><small>'+fact(ev.scope)+' · 未采用</small></article>';
        }).join(""):"<p>暂无证据完整的已确认问题。待核线索保留在问题列表。</p>");
      }
      if(records?.adoption&&!form&&ix===5){
        const a=records.adoption;
        const receipt=x=>[fact(x.role),fact(x.runner_id||x.project||"平台"),fact(x.version||x.commit_id),fact(({used:"有使用回执",loaded:"仅装载",unavailable:"不可用"})[x.state]||x.state),'<details><summary>来源与摘要</summary>'+fact(x)+'</details>'];
        body='<h4>生效与回退</h4><p>'+fact(a.first_use_scope)+' · '+a.first_use.length+' 组首用 · '+a.receipts.length+' 条回执</p>'+
          (a.first_use.length?table(["角色","宿主或项目","版本","状态","凭据摘要"],a.first_use.map(receipt)):"")+
          '<p>'+fact(a.missing.join("。"))+'</p><details><summary>指引版本与全部回执</summary><p>'+fact(a.guides)+'</p>'+table(["角色","宿主或项目","版本","状态","凭据摘要"],a.receipts.map(receipt))+'</details>'+body;
      }
      if(!form&&!detail&&ix<=1)body=statusCards+cost+semanticInfo(sem)+body;
      if(ix===1&&detail)body=semanticInfo(r?.semantic)+body;
      const focused=box.contains(document.activeElement)?document.activeElement.dataset.filter:null;
      box.onchange=e=>{
        const key=e.target.dataset.filter;
        if(!Object.hasOwn(filters,key))return;
        filters[key]=e.target.value;
        renderI();
      };
      box.innerHTML='<nav class="nav nav-tabs ev-tabs">'+pages.map((s,i)=>'<button class="nav-link '+(i===ix?'active':'')+'" data-ix="'+i+'">'+s+'</button>').join("")+'</nav><div class="mt-3" style="overflow-wrap:anywhere">'+(detail||[3,4].includes(ix)?fromBatch:"")+body+'</div><hr>'+go("old","工程走查与影子评测");
      if(focused)box.querySelector('[data-filter="'+focused+'"]')?.focus({preventScroll:true});
      if(focusTrace){
        const trace=[...box.querySelectorAll("details[data-trace]")].find(el=>el.dataset.trace===focusTrace);
        if(trace)([...trace.querySelectorAll("[data-receipt]")].find(el=>el.dataset.receipt===focusReceipt)||trace.querySelector("summary")).focus({preventScroll:true});
      }
      box.onclick=e=>{
        const button=e.target.closest("[data-receipt]");
        if(button){
          const expand=button.getAttribute("aria-expanded")!=="true";
          for(const b of button.closest("details").querySelectorAll("[data-receipt]")){
            const show=b===button&&expand;
            b.setAttribute("aria-expanded",String(show));
            b.nextElementSibling.hidden=!show;
          }
          button.scrollIntoView({block:"nearest"});
          return;
        }
        const v=e.target.closest("[data-ix]")?.dataset.ix;if(v==null||loading)return;
        if(v==="old"){box.onchange=null;serial++;clearInterval(refresh);box.onsubmit=null;start.textContent="＋ 发起走查";load();return}
        form=false;detail=v.includes(":");
        if(detail){chosen=Number(v.split(":")[1]);ix=v.startsWith("path")?1:2}else ix=Number(v);
        renderI()
      };
      box.onsubmit=e=>{
        e.preventDefault();if(loading)return;
        const fields=e.target.elements;
        if(e.target.id==="insight-policy")return scan({op:"policy",...(fields.token_target?{semantic_enabled:fields.semantic_enabled.checked,token_target:Number(fields.token_target.value)}:{}),events:fields.events.checked,timer:fields.timer.checked,rate:Number(fields.rate.value)});
        lo=fields.lo.value;hi=fields.hi.value;chosen=null;
        scan({op:"manual",lo:lo?Date.parse(lo)/1000:0,hi:hi?Date.parse(hi)/1000:0})
      };
    }
    async function scan(cmd){
      if(!box.isConnected||space!==workspaceId||route()!=="evolution"){clearInterval(refresh);return}
      if(loading)return;
      loading=true;start.disabled=true;let id=++serial;
      if(cmd)box.textContent=cmd.op==="manual"?"正在分析授权记录，请稍候。模型分析可能需要一至两分钟。":"正在保存分析策略…";
      try{
        let res=await request(url+"/insights",cmd);
        if(id!==serial||space!==workspaceId||!box.isConnected)return;
        if(cmd){form=false;detail=false}
        if(cmd||JSON.stringify(res)!==JSON.stringify(records)){
          records=res;
          if(cmd||!box.querySelector("form"))renderI();
        }
      }catch(e){records=null;box.textContent="分析未完成或权限已变化。请刷新重试，原业务未改变。"}
      finally{loading=false;start.disabled=false}
    }
    let refresh;
    queueMicrotask(()=>{box=region.querySelector("#shadow-panel");if(!box)return;refresh=setInterval(()=>scan(),15000);scan()});
    return '<section class="card"><div class="card-body" id="shadow-panel">正在读取评测记录…</div></section>';
  }
  function projectWorkbench() {
    const target=agentViewTarget();
    if(overview&&(!avLegacy()||!target)){
      return '<div class="agent-view-page">'+renderAgentScope(target)+renderWorkspaceObservations()+'</div>';
    }
    if(overview&&!target){
      return '<div class="agent-view-page">'+renderAgentScope(null)+renderWorkspaceObservations()+'</div>';
    }
    if(overview&&target&&(projectsView?.key!==projectFeatureKey()||!projectsView?.data)){
      return '<div class="agent-view-page">'+renderAgentScope(target)+projectsPageContent(()=>" ",false,target)+renderObservationRecords()+'</div>';
    }
    return projectsPageContent((project,data)=>{
      const params=projectParams();
      const agents=projectRows(data.agents);
      const [selected,agent,session]=projectWorkbenchSelection(data,params);
      const scopedChoice=Boolean(params.agent||params.session||params.delegation||params.decision||params.task||params.scope_task);
      const todoRows=Array.isArray(data.todos)?data.todos:projectRows(data.decisions).filter(item=>item.can_decide)
        .map(item=>({decision_id:item.id,title:item.title||"裁决 #"+item.id}));
      const todos=[...new Map(todoRows.map(todo=>[todo.decision_id?"decision:"+todo.decision_id:
        JSON.stringify([todo.session_id,todo.task_id,todo.id]),todo])).values()];
      const tasks=projectRows(selected.tasks);
      const items=projectRows(selected.decisions);
      const delegation=selected.delegation;
      const sessions=projectRows(selected.current_sessions);
      const history=projectRows(selected.historical_sessions);
      const queue=todos.length?'<ul class="projects-reference-list">'+todos.map(todo=>'<li>'+
        projectObjectLink(project,todo.title||"查看待办",todo.decision_id?{decision:todo.decision_id}:
          todo.session_id?{session:todo.session_id}:{task:todo.task_id})+'</li>').join("")+'</ul>':empty("当前没有待我处理的事项。");
      const roleOverview=data.agent_overview||data;
      const progress=new Map(agents.map(item=>[agentKey(item),projectAgentProgress(roleOverview,item)]));
      const agentList=rows=>'<ul class="project-agent-list">'+rows.map(item=>'<li><a class="projects-agent'+
        (agentKey(agent)===agentKey(item)?' is-selected':"")+'" href="'+esc(projectViewUrl(project,"project-workbench",{...projectWorkbenchContext(project),agent:agentKey(item)}).href)+'"'+
        (agentKey(agent)===agentKey(item)?' aria-current="page"':"")+'><span class="projects-agent-avatar" aria-hidden="true">'+
        esc(projectAgentInitials[item.role_id]||(item.name||projectAgentLabel(item.role_id)).slice(0,2))+'</span><span class="projects-agent-copy"><strong>'+
        esc(item.name||projectAgentLabel(item.role_id))+'</strong><small>'+esc(progress.get(agentKey(item)).summary)+'</small></span></a></li>').join("")+'</ul>';
      const groups=Object.entries(agentActivity).map(([state,name])=>{
        const rows=agents.filter(item=>progress.get(agentKey(item)).state===state);
        const scopeNote=state==="unknown"?'<p class="projects-agent-reason">'+
          (rows.every(item=>!item.instance_id)?"这些角色暂无可报告状态的运行实例记录。下方显示最近的可读工作。":
            "这些角色暂无可核验的当前活动。下方显示最近的可读工作。")+'</p>':"";
        return rows.length?'<section><h3 class="projects-agent-group">'+name+' · '+rows.length+'</h3>'+scopeNote+agentList(rows)+'</section>':"";
      }).join("");
      const list=agents.length?groups:empty("项目内暂无可见智能体。");
      const disclosure=(title,body,open=false)=>'<details class="projects-agent-disclosure"'+(open?' open':"")+
        '><summary>'+esc(title)+'</summary>'+body+'</details>';
      const sessionTitle=item=>item.title||item.name||item.id;
      const sessionLinks=(rows,historical=false)=>'<ul class="projects-reference-list">'+rows.map(item=>'<li>'+
        projectObjectLink(project,sessionTitle(item)+(item.purpose==="source"?" · 原会话段 #"+item.id:""),
          {agent:agentKey(agent),session:item.id,delegation:item.delegation_id,history:historical?"1":"0"})+'</li>').join("")+'</ul>';
      const sourceFact=session?.purpose==="source"?'<p class="text-secondary">原会话段 <strong>#'+esc(session.id)+'</strong></p>'+
        (session.origin_event_id?'<p class="text-secondary">原始事件 #'+esc(session.origin_event_id)+'</p>':""):"";
      const lines=projectRows(data.events).filter(item=>String(item.session_id)===String(session?.id));
      const chat=session?'<div class="project-session-title"><h3>'+esc(sessionTitle(session))+'</h3>'+sourceFact+
        (delegation?.title?'<p class="text-secondary">'+esc(delegation.title)+'</p>':"")+'</div>'+
        (lines.length?'<ol class="project-event-list">'+lines.map(event=>'<li>'+
          '<div class="project-event-meta"><strong>'+esc(event.direction==="inbound"?"入站消息":event.direction==="outbound"?"出站消息":"会话事件")+' #'+esc(event.id)+'</strong>'+
          '<time>'+esc(timestamp(event.sent_at??event.recorded_at))+'</time></div>'+
          terms([["业务状态",({accepted:"已受理",not_accepted:"未受理",pending:"待办理",reply:"业务回复"})[event.state]||tr(event.state)],
            ["内容状态",({available:"正文已留存",restricted:"正文不可查看",unavailable:"正文不可用",recalled:"已撤回",purged:"已清理"})
              [event.body_state??event.content_state]||tr(event.content_state)],
            ["发送状态",event.transmission==="channel_accepted"?"渠道已受理":masterNotificationStates[event.transmission]||tr(event.transmission)]])+
          (event.body_state==="available"&&typeof event.body==="string"&&event.body?
            disclosure("查看已授权正文",'<p>'+esc(event.body)+'</p>'):"")+'</li>').join("")+'</ol>':
          params.session?empty("该会话暂无可见事件。"):
            projectObjectLink(project,"查看该会话事件",{session:session.id,delegation:session.delegation_id}))+
        (data.next_event_before?'<button type="button" class="btn btn-outline-secondary" data-project-feature="more-events"'+
          (projectsView?.loading?' disabled':"")+'>加载更早事件</button>':""):"";
      const selectedHistorical=Boolean(session&&history.some(item=>String(item.id)===String(session.id)&&
        item.delegation_id===session.delegation_id));
      const showHistory=params.history==="1"||(!params.history&&Boolean((params.session||params.delegation)&&selectedHistorical));
      const assignmentStatus=item=>item.state==="completed"?"已完成":item.planning_state==="submitted"?"规划已提交":
        projectStage(item.delivery_state)||tr(item.state);
      const assignments=projectRows(selected.delegations);
      const delegationLinks=(rows,historical=false)=>'<ul class="projects-reference-list projects-delegation-links">'+rows.map(item=>{
        const target=projectViewUrl(project,"project-workbench",{...projectWorkbenchContext(project),
          agent:agentKey(agent),delegation:item.id,history:historical?"1":"0"});
        return '<li><a class="btn btn-outline-secondary" href="'+esc(target.href)+'"'+
          (item.id===delegation?.id?' aria-current="page"':"")+'>打开委派 #'+esc(item.id)+'</a>'+
          '<span class="text-secondary">'+[item.title?taskDisplayTitle(item.title):"",assignmentStatus(item)].filter(Boolean).map(esc).join(" · ")+'</span></li>';
      }).join("")+'</ul>';
      const matchesRole=item=>item.role_id===agent?.role_id||projectRows(item.role_ids).includes(agent?.role_id);
      const currentAssignments=(agent?projectRows(roleOverview.delegations).filter(matchesRole):assignments).filter(item=>item.historical===false);
      const linkedAssignments=!scopedChoice&&!session&&assignments.length?
        '<section class="projects-linked-work"><h3>已关联委派</h3>'+delegationLinks(assignments)+"</section>":"";
      const historyAssignments=assignments.filter(item=>item.historical===true&&
        !history.some(source=>source.delegation_id===item.id));
      const workView=session&&!selectedHistorical?chat:
        !scopedChoice?'<div class="projects-coordination-empty">'+empty("当前项目尚未关联协调会话。")+'</div>':
        empty(data.target_missing?"目标不存在或当前账号无权查看。":"当前没有可见的工作会话。");
      const pastView=(history.length?sessionLinks(history,true):empty("当前没有可见的历史会话。"))+
        (historyAssignments.length?delegationLinks(historyAssignments,true):"");
      const switches='<div class="nav projects-session-tabs" role="tablist" aria-label="会话视图">'+
        [["current","当前工作"],["history","历史会话"]].map(([key,title])=>{
          const active=(key==="history")===showHistory;
          return '<button type="button" class="nav-link" role="tab" id="project-session-tab-'+key+
            '" data-project-session-tab="'+key+'" aria-controls="project-session-panel-'+key+'" aria-selected="'+active+
            '" tabindex="'+(active?0:-1)+'">'+title+'</button>';
        }).join("")+'</div>';
      const renderSessionViews=decisionPanel=>
        '<div role="tabpanel" id="project-session-panel-current" aria-labelledby="project-session-tab-current" tabindex="0"'+
        (showHistory?' hidden':"")+'>'+workView+(sessions.length?sessionLinks(sessions):"")+
        (selectedHistorical||delegation?.historical===true?"":decisionPanel)+'</div>'+
        '<div role="tabpanel" id="project-session-panel-history" aria-labelledby="project-session-tab-history" tabindex="0"'+
        (!showHistory?' hidden':"")+'>'+pastView+(params.session&&selectedHistorical?chat:"")+
        (selectedHistorical||delegation?.historical===true?decisionPanel:"")+'</div>';
      const decisionList=items.length?'<ul class="projects-reference-list">'+items.map(item=>'<li'+
        (selected.decision?.id===item.id?' id="project-selected-decision" tabindex="-1"':"")+'>'+
        projectObjectLink(project,item.title||"裁决 "+item.id,{decision:item.id})+
        (item.status||item.choice?'<p class="text-secondary">'+esc(item.status||tr(item.choice)||item.choice)+'</p>':"")+
        (item.summary?'<p>'+esc(item.summary)+'</p>':"")+
        (item.can_decide && item.detail_path && existingId(item.task_id) && existingId(item.id)?
          '<a class="btn btn-outline-secondary" data-project-link-focus="decision:'+esc(item.id)+'" href="'+
            esc(projectWorkbenchTaskUrl(item.task_id,project,"decision:"+item.id,{master_question:item.id}).href)+'">打开已有办理入口</a>':"")+
        '</li>').join("")+'</ul>':"";
      const related=tasks.length?'<section class="projects-agent-facts"><h3>关联任务</h3><ul class="projects-reference-list">'+tasks.map(task=>
        '<li><a data-project-link-focus="task:'+esc(task.id)+'" href="'+
        esc(projectWorkbenchTaskUrl(task.id,project,"task:"+task.id).href)+'">任务 #'+esc(task.id)+' 详情'+
        (task.title?' · '+esc(taskDisplayTitle(task.title)):"")+'</a>'+
        (task.board_status||task.status||task.quality?'<p class="small text-secondary">'+
          [projectBoardStates[task.board_status]||tr(task.status),task.quality?reportQuality(task.quality):""]
            .filter(Boolean).map(esc).join(" · ")+'</p>':"")+taskControlNotice(taskControlDto(task))+taskControlEntry(task.id,true)+'</li>').join("")+'</ul></section>':"";
      const todoCount=Number.isSafeInteger(data.todo_count)?data.todo_count:todos.length;
      const ui=projectWorkbenchUi();
      const historyWork=delegation?.historical===true?delegation:null;
      const currentWork=delegation?.historical===false?delegation:null;
      const workStatus=agent?agentActivity[progress.get(agentKey(agent))?.state]:"";
      const taskFor=(work,source)=>tasks.find(task=>task.id===(agentViewScope()??source?.task_id??work?.task_id));
      const contextHeader=(key,work,source,signal,hidden)=>{
        const task=taskFor(work,source);
        const id=task?.id??source?.task_id??work?.task_id;
        const context=[task?.title||work?.title?taskDisplayTitle(task?.title||work.title):"",
          source?(source.purpose==="source"?"原会话段 #":"会话 #")+source.id:"",
          id?"任务 #"+id:"",work?"委派 #"+work.id:""].filter(Boolean).map(esc).join(" · ");
        return '<div class="projects-conversation-context" data-project-heading-view="'+key+'"'+(hidden?' hidden':"")+'>'+
          '<div class="projects-conversation-title"><h2>'+esc(agent?.name||(agent?projectAgentLabel(agent.role_id):
            source&&data.default_session_id===source.id?"项目协调会话":"会话与委派"))+'</h2>'+
          (signal?'<span class="badge projects-agent-count">'+esc(signal)+'</span>':"")+'</div>'+
          '<div class="projects-conversation-summary"><div>'+
          (context?'<p class="text-secondary">'+context+'</p>':"")+
          taskControlNotice(taskControlDto(task))+
          (key==="current"&&work?.current_generation?'<p class="text-secondary">当前代次 '+esc(work.current_generation)+'</p>':"")+
          (key==="current"&&currentAssignments.length>1?delegationLinks(currentAssignments):"")+'</div>'+
          '</div></div>';
      };
      const scopedEvidence=projectRows(selected.evidence).concat(tasks.flatMap(task=>projectRows(task.external_references)));
      const projectMaterials=projectRows(data.references).concat(projectRows(data.external_references));
      const materials=projectMaterials.length?disclosure("项目参考资料",projectReferences(projectMaterials,"")):"";
      const returnTask=projectReturnTarget(taskReturnParam,"#task",project);
      const returnLink=returnTask?'<a class="btn btn-outline-secondary" href="'+esc(returnTask.href)+'">返回任务 #'+
        esc(returnTask.searchParams.get("task"))+' 详情</a>':"";
      const currentTask=taskFor(delegation,session);
      const next=currentTask?.next_action||currentTask?.blocked_reason;
      const detailBody=delegation||session||currentTask?terms([
        ["委派",delegation?"#"+delegation.id:null],
        ["会话",session?(session.purpose==="source"?"原会话段 #":"会话 #")+session.id:null],
        ["经办",agent?.name||(agent?projectAgentLabel(agent.role_id):null)],
        ["状态",currentTask?(projectBoardStates[currentTask.board_status]||tr(currentTask.status)):delegation?assignmentStatus(delegation):null],
        ["质量结论",currentTask?.quality?reportQuality(currentTask.quality):null],
        ["下一步",next||null]
      ])+related+(delegation?disclosure("当次依据",projectReferences(selected.basis??delegation.basis,"本次委派暂无可读依据。")):"")+
        disclosure("外部证据",projectReferences(scopedEvidence,"当前没有可读外部证据。")):
        terms([["当前项目",project.name||project.id]])+
        empty("尚未选择有可读关联的工作。")+related;
      const logBack=projectReturnTarget("agent_log_return","#project-workbench",project);
      const returnLog=logBack?'<a class="btn btn-outline-secondary" href="'+esc(logBack.href)+'">返回工作日志</a>':"";
      return '<div class="projects-workbench agent-view-page"><div class="projects-workbench-toolbar"><span class="text-secondary">'+
        esc(project.name||project.id)+'</span><div class="cluster" aria-label="智能体视图操作">'+
        '<button type="button" class="btn btn-primary" data-project-workbench-queue aria-controls="project-workbench-queue" aria-expanded="'+
        ui.queue+'">待我处理 '+todoCount+'</button></div></div>'+
        '<section id="project-workbench-queue" class="projects-queue-panel" aria-labelledby="project-workbench-queue-title"'+
        (ui.queue?"":" hidden")+'><h2 id="project-workbench-queue-title">待我处理</h2>'+
        (todoCount>todos.length?'<p class="text-secondary">当前显示前 '+todos.length+' 项</p>':"")+queue+'</section>'+
        (returnLink||returnLog?'<nav class="projects-workbench-return cluster" aria-label="来源">'+returnLink+returnLog+'</nav>':"")+
        renderAgentScope(project)+
        '<div class="projects-agent-layout agent-view-grid"><section class="projects-agent-rail"><div class="projects-agent-heading"><h2>项目智能体</h2>'+
        '<span class="badge projects-agent-count">'+agents.length+'</span></div><div class="agent-view-scroll" tabindex="0" aria-label="智能体列表">'+list+'</div></section>'+
        '<section class="projects-agent-session" aria-label="会话与委派">'+
        '<div class="agent-view-column-head">'+contextHeader("current",currentWork,selectedHistorical?null:session,workStatus,showHistory)+
        contextHeader("history",historyWork,selectedHistorical?session:null,"历史会话",!showHistory)+switches+'</div>'+
        '<div class="agent-view-scroll" tabindex="0" aria-label="当前工作或历史会话">'+linkedAssignments+
        renderSessionViews(decisionList?'<section class="projects-session-decisions"><h3>裁决</h3>'+decisionList+'</section>':"")+
        (data.next_after?'<button type="button" class="btn btn-outline-secondary" data-project-feature="more-agent"'+
          (projectsView?.loading?' disabled':"")+'>加载更多委派</button>':"")+'</div></section>'+
        '<section class="agent-view-detail" aria-label="工作详情"><header class="projects-agent-heading"><h2>工作详情</h2></header>'+
        '<div class="agent-view-scroll" tabindex="0" aria-label="工作详情内容">'+detailBody+materials+
        runtimeSourceLinks(data.runtime_authorization_requests)+
        '<div id="agent-observation-context">'+observationContextBody()+'</div></div></section>'+
        '</div><details id="av-records" class="mt-3"'+(new URLSearchParams(location.search).has("observe_kind")?' open':'')+'><summary>工作日志与记录</summary>'+renderObservationRecords()+'</details>'+
        (new URLSearchParams(location.search).has("log_open")?renderAgentWorkLog(project):"")+'</div>';
    },false,target);
  }
  let workbenchUiState;
  function projectWorkbenchUi() {
    const key=projectFeatureKey();
    if(workbenchUiState?.key!==key) workbenchUiState={key,queue:false};
    return workbenchUiState;
  }
  function selectProjectSessionTab(tab) {
    const switches=tab.closest(".projects-session-tabs");
    for(const option of switches.querySelectorAll("[data-project-session-tab]")){
      const active=option===tab;
      option.tabIndex=active?0:-1;
      option.setAttribute("aria-selected",String(active));
      document.getElementById(option.getAttribute("aria-controls")).hidden=!active;
    }
    for(const heading of region.querySelectorAll("[data-project-heading-view]")){
      heading.hidden=heading.dataset.projectHeadingView!==tab.dataset.projectSessionTab;
    }
    const project=agentViewTarget();
    const url=new URL(location.href);
    url.searchParams.set("history",tab.dataset.projectSessionTab==="history"?"1":"0");
    history.replaceState(history.state,"",url);
    for(const link of region.querySelectorAll(".projects-agent-session a[data-project-link-focus]")){
      const destination=new URL(link.href);
      destination.searchParams.set(workbenchReturnParam,projectReturnSnapshot(project,link.dataset.projectLinkFocus));
      link.href=destination.href;
    }
    tab.focus();
  }
  region.addEventListener("click",event=>{
    const tab=event.target.closest("[data-project-session-tab]");
    if(tab){selectProjectSessionTab(tab);return;}
    const queue=event.target.closest("[data-project-workbench-queue]");
    if(queue){
      const ui=projectWorkbenchUi();
      ui.queue=!ui.queue;
      region.querySelector("#project-workbench-queue").hidden=!ui.queue;
      queue.setAttribute("aria-expanded",String(ui.queue));
      return;
    }
  });
  region.addEventListener("keydown",event=>{
    const tab=event.target.closest("[data-project-session-tab]");
    if(!tab||!["ArrowLeft","ArrowRight","Home","End"].includes(event.key)) return;
    const tabs=[...tab.closest(".projects-session-tabs").querySelectorAll("[data-project-session-tab]")];
    const target=event.key==="Home"?tabs[0]:event.key==="End"?tabs.at(-1):tabs.find(item=>item!==tab);
    event.preventDefault();
    selectProjectSessionTab(target);
  });
  const projectAgentRoles={"test-leader":"Tester Leader","test-worker":"Tester Worker","test-auditor":"Auditor",
    "test-asset":"测试资产","test-repeator":"重测"};
  function projectAgentLabel(role) {
    return projectAgentRoles[role]||role||"项目角色";
  }
  const agentKey=agent=>agent&&(agent.id||agent.instance_id||agent.role_id);
  function projectWorkbenchSelection(data,params) {
    if(data.selected) return [data.selected,data.selected.agent,data.selected.session];
    const agents=projectRows(data.agents),delegations=projectRows(data.delegations),sessions=projectRows(data.sessions),
      decisions=projectRows(data.decisions);
    const byId=(rows,id)=>id==null?null:rows.find(item=>String(item.id)===String(id));
    const decision=byId(decisions,params.decision);
    const delegation=byId(delegations,params.delegation??decision?.delegation_id)||
      ((params.task||params.scope_task) && delegations.length===1?delegations[0]:null);
    const agent=agents.find(item=>agentKey(item)===params.agent)||
      (delegation?agents.find(item=>item.role_id===delegation.role_id):null);
    const roleWork=agent?delegations.filter(item=>item.role_id===agent.role_id||projectRows(item.role_ids).includes(agent.role_id)):delegations;
    const roleSessions=sessions.filter(item=>roleWork.some(work=>work.id===item.delegation_id));
    const historyFlag=item=>item.historical??byId(roleWork,item.delegation_id)?.historical;
    const historic=roleSessions.filter(item=>historyFlag(item)===true);
    const current=roleSessions.filter(item=>historyFlag(item)===false);
    const exactSessions=params.session?sessions.filter(item=>String(item.id)===params.session&&
      (!params.delegation||String(item.delegation_id)===params.delegation)):[];
    const exact=exactSessions.length===1?exactSessions[0]:byId(sessions,decision?.session_id);
    const primary=delegation?roleSessions.filter(item=>item.delegation_id===delegation.id):[];
    const ordinary=!params.agent&&!params.session&&!params.delegation&&!params.decision&&!params.task&&!params.scope_task;
    const session=exact||(ordinary?byId(sessions,data.default_session_id):primary.length===1?primary[0]:
      params.agent&&current.length===1?current[0]:null);
    const sessionWork=byId(delegations,session?.delegation_id)||delegation;
    const visibleDecisions=decision?[decision]:sessionWork?decisions.filter(item=>item.delegation_id===sessionWork.id):[];
    return [{delegation:sessionWork,decisions:visibleDecisions,decision,current_sessions:current,historical_sessions:historic,
      delegations:ordinary?roleWork:agent?roleWork:sessionWork?[sessionWork]:roleWork,
      tasks:projectRows(data.related_tasks).filter(row=>!sessionWork||!row.delegation_id||row.delegation_id===sessionWork.id)
        .concat(sessionWork?.task_id&&!projectRows(data.related_tasks).some(row=>row.id===sessionWork.task_id)?[{id:sessionWork.task_id}]:[]),
      evidence:session?.evidence,basis:sessionWork?.basis},agent,session];
  }
  function projectTaskCollaboration(task,detail) {
    const project=overview?.projects.find(project=>project.workspace_id===task.workspace_id&&project.id===task.project_id);
    if(!project) {
      if(task.project_id||!task.workspace_id) return "";
      const target={id:null,workspace_id:task.workspace_id,directTask:task.id};
      return '<a class="btn btn-outline-secondary btn-sm" data-project-link-focus="collaboration" href="'+esc(projectViewUrl(target,"project-workbench",{
        [taskReturnParam]:projectReturnSnapshot(target,"collaboration")} ).href)+'">智能体视图</a>';
    }
    const relations=detail.project_relations||{};
    const links=[
      ...projectRows(relations.delegations).map(item=>({delegation:item.id,label:"打开委派 #"+item.id})),
      ...projectRows(relations.sessions).map(item=>({session:item.id,delegation:item.delegation_id,label:"打开会话 "+(item.title||item.name||"#"+item.id)})),
      ...projectRows(relations.decisions).map(item=>({decision:item.id,label:"打开裁决 #"+item.id}))
    ];
    const back=currentBoardReturn();
    const related=projectRows(relations.related_tasks).filter(row=>existingId(row.id)&&row.id!==task.id);
    function collaboration(label,focus,parameters){
      const href=projectViewUrl(project,"project-workbench",{...back,...parameters,...(parameters.task?{scope_task:task.id}:{}),
        [taskReturnParam]:projectReturnSnapshot(project,focus)});
      return '<a class="btn btn-outline-secondary btn-sm" data-project-link-focus="'+esc(focus)+'" href="'+esc(href.href)+'">'+esc(label)+'</a>';
    }
    return collaboration("智能体视图","collaboration",{task:task.id})+
      links.filter(link=>link.session||link.decision||link.delegation).map(link=>
        collaboration(link.label,link.session?"session:"+link.session+":"+link.delegation:
          link.decision?"decision:"+link.decision:"delegation:"+link.delegation,{
          ...(link.session?{session:link.session}:{}),...(link.decision?{decision:link.decision}:{}),
          ...(link.delegation?{delegation:link.delegation}:{})})).join("")+
      related.map(row=>'<a class="btn btn-outline-secondary btn-sm" href="'+esc(projectTaskUrl(row.id,project).href)+'">'+
        esc(projectAgentLabel(row.role_id)+" #"+row.id)+'</a>').join("");
  }
  async function restoreProjectBoard() {
    const key=projectBoardMemory();
    let saved;
    try { saved=JSON.parse(sessionStorage.getItem(key)||"null"); } catch {}
    const explicit=existingId(new URLSearchParams(location.search).get("board_focus"));
    const id=explicit||saved?.id;
    if(!id || (explicit && saved && saved.id!==explicit)) return;
    const link=region.querySelector('[data-project-board-task="'+id+'"]');
    if(!link && saved?.column && projectRows(projectsView?.data?.items).filter(task=>task.board_status===saved.column).length<saved.rows) {
      await loadProjectsFeature(saved.column);return;
    }
    if(!link) return;
    try {sessionStorage.removeItem(key);} catch {}
    const url=new URL(location.href);
    url.searchParams.delete("board_focus");
    history.replaceState(history.state,"",url);
    const scroll=region.querySelector(".project-board-scroll");
    if(scroll && saved) scroll.scrollLeft=saved.left;
    requestAnimationFrame(()=>{if(link.isConnected){link.focus({preventScroll:true});if(saved) window.scrollTo(0,saved.top);}});
  }
  region.addEventListener("submit",event=>{
    if(event.target.id!=="project-board-search") return;
    event.preventDefault();
    const params=Object.fromEntries([...new FormData(event.target)].map(([key,value])=>[key,String(value).trim()]));
    const project=selectedProject();
    if(project) location.assign(projectViewUrl(project,"project-board",params).href);
  });
  region.addEventListener("change",event=>{
    if(event.target.id!=="project-board-jump" || route()!=="project-board") return;
    const state=event.target.value;
    if(!Object.hasOwn(projectBoardStates,state)) return;
    const board=region.querySelector(".project-board-scroll");
    const column=board?.querySelector('[data-project-column="'+state+'"]');
    if(column) board.scrollLeft+=column.getBoundingClientRect().left-board.getBoundingClientRect().left;
  });
  region.addEventListener("click",event=>{
    const control=event.target.closest("[data-project-feature]");
    const action=control?.dataset.projectFeature;
    if(action==="retry"){projectsView=null;void loadProjectsFeature();return;}
    if(action==="more"){void loadProjectsFeature(control.dataset.boardState);return;}
    if(action==="more-agent"){void loadProjectsFeature("agents");return;}
    if(action==="more-events"){void loadProjectsFeature("events");return;}
    const link=event.target.closest("[data-project-board-task]");
    const target=existingId(link?.dataset.projectBoardTask);
    if(route()!=="project-board"||!target||event.button!==0||event.ctrlKey||event.metaKey||event.shiftKey||event.altKey) return;
    try {sessionStorage.setItem(projectBoardMemory(),JSON.stringify({id:target,left:region.querySelector(".project-board-scroll")?.scrollLeft||0,
      top:window.scrollY,column:link.dataset.boardState,
      rows:projectRows(projectsView?.data?.items).filter(task=>task.board_status===link.dataset.boardState).length}));} catch {}
  });

  async function loadProject() {
    const project = selectedProject();
    if (!project?.workspace_id) { projectView = null; display(); return; }
    if(projectNodesRoute()) return loadProjectNodes(project);
    if(knowledgeProjectRoute()) {void loadKnowledgeView();return;}
    const base = projectBase(project);
    const permission = action => workspaceAllows(action,project.workspace_id,project.id,"project",project.id);
    const results = await Promise.allSettled([
      !engineeringMode ? projectTasks(project) : null,
      permission("iteration_link.read") ? request(base + "/iteration-links") : null,
      project.report_version ? request(base + "/reports/" + project.report_version) : null,
    ]);
    if (project !== selectedProject()) return;
    projectView = {tasks:results[0].value,links:results[1].value || [], report:results[2].value, problems:results.filter(x => x.status === "rejected").map(x => x.reason.message)};
    display();
  }

  function projectTasks(project,after=0) {
    const query=new URLSearchParams({workspace_id:project.workspace_id,project_id:project.id,after});
    return request("/v1/workbench/overview?"+query);
  }
  const knowledgeCategories={basis:"测试依据",skill:"测试技能与执行指引",asset:"测试资产",knowledge:"测试知识库",environment:"环境与数据参考"};
  const knowledgeRouter="/v1/workbench/knowledge-sources";
  const knowledgeCategoryRouter="/v1/workbench/knowledge/categories";
  let knowledgeView=null;
  const knowledgeProjectRoute=()=>!engineeringMode&&route()==="project"&&new URLSearchParams(location.search).get("project_tab")==="knowledge";
  const knowledgeRunnerRoute=()=>!engineeringMode&&route()==="execution-nodes"&&new URLSearchParams(location.search).get("runner_view")==="knowledge";
  function knowledgeRunnerUrl({project,node,runner}={}) {
    return catalogUrl("execution-nodes",{runner_view:"knowledge",...(project?{runner_project:project}:{}),
      ...(node?{runner_node:node}:{}),...(runner?{runner_id:runner}:{})});
  }
  function projectDetailTabs(project) {
    const board=route()==="project-board",knowledge=knowledgeProjectRoute(),nodes=projectNodesRoute();
    const tabs=[["项目概况","project",{},!board&&!knowledge&&!nodes],["项目看板","project-board",{},board],
      ["知识索引","project",{project_tab:"knowledge"},knowledge],
      ["可用执行机","project",{project_tab:"execution-nodes"},nodes]];
    return '<nav class="nav nav-tabs workbench-role-tabs project-detail-tabs" aria-label="项目详情视图">'+
      tabs.map(([label,page,params,current])=>
        '<a class="nav-link" href="'+esc(projectViewUrl(project,page,params).href)+'"'+(current?' aria-current="page"':"")+'>'+label+'</a>').join("")+'</nav>';
  }
  let projectNodesView=null;
  const projectNodesRoute=()=>!engineeringMode&&route()==="project"&&
    new URLSearchParams(location.search).get("project_tab")==="execution-nodes";
  const projectNodesKey=project=>JSON.stringify([accountIdentity?.principal_id,project.workspace_id,project.id]);
  const projectNodesPath=project=>"/v1/workbench/projects/"+encodeURIComponent(project.workspace_id)+
    "/"+encodeURIComponent(project.id)+"/execution-nodes";
  function projectNodesCurrent(view) {
    const project=projectNodesRoute()&&isSignedIn()?selectedProject():null;
    return Boolean(project&&projectNodesView===view&&view.key===projectNodesKey(project)&&!view.controller.signal.aborted);
  }
  function clearProjectNodes() {
    projectNodesView?.controller.abort();
    projectNodesView=null;
  }
  function useProjectNodes(view,data) {
    if(!Array.isArray(data.nodes)||!["automatic","explicit"].includes(data.mode)||
        !Number.isSafeInteger(data.version)||typeof data.can_manage!=="boolean") throw new Error("Invalid execution node policy");
    view.data=data;
    view.selected=new Set(data.nodes.filter(node=>node.configured).map(node=>node.node_id));
    view.defaultNode=data.default_node_id||"";
    view.mode=data.mode;
    view.preferences={...data.role_defaults};
    view.search="";
    view.editing=false;
  }
  async function loadProjectNodes(project,{message="",focus=""}={}) {
    clearProjectNodes();
    const view={key:projectNodesKey(project),path:projectNodesPath(project),controller:new AbortController(),loading:true,message};
    projectNodesView=view;
    display();
    try {
      const data=await request(view.path,undefined,undefined,view.controller.signal);
      if(projectNodesCurrent(view)) useProjectNodes(view,data);
    } catch(error) {
      if(projectNodesCurrent(view)) view.problem=projectNodesProblem(error);
    } finally {
      if(projectNodesCurrent(view)){
        view.loading=false;
        display();
        if(focus) document.getElementById(focus)?.focus({preventScroll:true});
      }
    }
  }
  function projectNodesProblem(error) {
    if([401,403].includes(error.status)) return "当前身份无权读取或修改此项目的执行机配置。";
    if(error.status===404) return "项目或执行机配置入口当前不可用。";
    return "暂时无法读取或保存执行机配置，请重试。";
  }
  const projectNodesStates={online:"在线",idle:"在线 · 空闲",available:"在线 · 有空余",busy:"在线 · 忙碌",
    full:"已占满",offline:"离线",disabled:"未启用",not_enabled:"未启用",unavailable:"暂不可领取",
    unknown:"状态待核实",unauthorized:"项目授权失效",mismatch:"与领取条件不匹配"};
  const projectNodesReasons={workspace_has_no_registered_nodes:"当前工作空间没有已登记执行机。",
    no_authorized_project_nodes:"当前项目没有获准的执行机。",explicit_empty:"当前项目已启用候选清单，清单为空。",
    no_currently_eligible_node:"当前候选均暂不可领取。",node_visibility_restricted:"当前身份无权查看执行机登记与运行状态。",
    node_scope_unavailable:"当前项目领取授权无效。",registration_not_active:"执行机登记尚未启用。",
    worker_poll_unobserved:"暂无有效的执行机连接回报。",worker_poll_stale:"执行机连接回报已过期。",
    inspector_or_production_not_ready:"Inspector 或正式领取尚未就绪。",capacity_full:"暂无剩余容量。",
    role_mismatch:"任务角色不匹配。",environment_mismatch:"运行环境不匹配。"};
  async function showDelegations(page){
    const space=workspaceId,task=page==="task"?scopedTask()?.id:agentViewScope(),project=page==="task"?null:agentViewTarget()?.id;
    if(page==="task"&&!task)return;
    const isTask=page==="task";
    let block=null;
    if(isTask){
      block=document.createElement("section");
      block.className="card task-delegation-card";
      block.innerHTML='<div class="card-body text-secondary small">正在读取委派进度…</div>';
      $("#direct-header").append(block);
    }
    const current=()=>workspaceId===space&&page===route()&&(!isTask||block?.isConnected);
    const verdictBadge=s=>{
      const map={met:["已验证","bg-success-lt"],defect:["发现缺陷","bg-danger-lt"],missing:["缺证","bg-warning-lt"]};
      const [txt,cls]=map[s]||["待核","bg-secondary-lt"];
      return '<span class="badge col-nowrap '+cls+'">'+txt+'</span>';
    };
    const renderDelegationDetail=x=>{
      const rpt=x.browser_report;
      const verdicts=rpt?.decision?.verdicts||[];
      const reportHtml=rpt?'<div class="task-delegation-report"><div class="task-delegation-head"><h4 class="task-subhead my-0">Tester Leader 评估</h4>'+
        '<span class="badge bg-secondary-lt">执行尝试 #'+esc(rpt.attempt)+'</span>'+
        '<span class="badge '+(rpt.total&&rpt.verified===rpt.total?'bg-success-lt':'bg-warning-lt')+'">已核对 '+esc(rpt.verified)+' / '+esc(rpt.total)+'</span></div>'+
        terms([["评估结论",rpt.decision.summary],["待补齐缺口",rpt.decision.gaps],["后续建议",rpt.decision.next]])+
        (verdicts.length?'<div class="task-table-compact mt-2">'+listing(["验收项","结论","实测证据"],verdicts.map(v=>[
          '<span class="col-code">'+esc(v.key)+'</span>',verdictBadge(v.status),esc(v.evidence||"—")
        ]),"暂无逐项核对记录")+'</div>':"")+
        (rpt.evidence_digest?'<details class="task-fold-table mt-2"><summary>证据摘要（SHA256）</summary><code class="d-block mt-1 small text-secondary text-break">'+esc(rpt.evidence_digest)+'</code></details>':"")+
        '</div>':"";
      const matHtml=x.materials?.length?'<details class="task-fold-table mt-2"><summary>材料读取与规划记录（'+x.materials.length+' 条）</summary><div class="task-table-compact mt-2">'+
        listing(["收件","版本","读取","评估","计划"],x.materials.map(m=>[m.receipt_id,m.version,m.reading,m.assessment,m.plan].map(v=>'<span class="col-nowrap">'+esc(v??"待核实")+'</span>')),"暂无材料记录")+'</div></details>':"";
      return '<article class="task-delegation-item"><div class="task-delegation-head"><strong>委派 #'+esc(x.work_id)+' · Tester Leader</strong>'+
        '<span class="badge '+(x.state==="等待分派"?"bg-warning-lt":"bg-info-lt")+'">'+esc(x.state||"待核实")+'</span>'+
        (x.runner?'<a class="btn btn-outline-secondary btn-sm ms-auto" href="?workspace='+encodeURIComponent(workspaceId)+'&focus_node='+encodeURIComponent(x.runner)+'#execution-nodes">查看执行机</a>':"")+'</div>'+
        terms([["当前原因",x.reason||"待核实"],["下一步",x.next_step||"—"],["选用方式",({automatic:"自动选用",explicit:"指定选用"})[x.mode]||x.mode||"—"],
          ["匹配 / 可用节点",(x.matched??"—")+" / "+(x.available??"—")],["执行机",x.runner||"未分配"]])+
        reportHtml+matHtml+'</article>';
    };
    try{
      const result=await request(task?"/v1/workbench/tasks/"+encodeURIComponent(task)+"/delegation":
        "/v1/workbench/workspaces/"+encodeURIComponent(space)+"/delegations");
      if(!current())return;
      const rows=result.items.filter(x=>(!task||String(x.task_id)===String(task))&&(!project||x.project_id===project));
      const waiting=rows.filter(x=>x.state==="等待分派");
      if(!isTask){
        // Option A: Keep #project-workbench header clean; only surface a compact alert strip when delegations are actually stuck in 等待分派.
        if(!waiting.length)return;
        block=document.createElement("section");
        block.className="card task-delegation-card task-delegation-alert";
        block.innerHTML='<details class="task-delegation-details"><summary class="task-delegation-summary"><span>待分派委派告警</span><span class="badge bg-warning-lt">'+waiting.length+' 项等待分派</span></summary><div class="card-body pt-2"><div class="task-table-compact">'+
          listing(["任务","状态","原因与下一步","匹配 / 可用","操作"],waiting.map(x=>[
            '<span class="col-code">#'+esc(x.task_id)+'</span>',
            '<span class="badge col-nowrap bg-warning-lt">'+esc(x.state)+'</span>',
            esc((x.reason||"待核实")+(x.next_step?" · "+x.next_step:"")),
            '<span class="col-nowrap">'+esc((x.matched??"—")+" / "+(x.available??"—"))+'</span>',
            '<span class="col-nowrap"><a class="btn btn-outline-secondary btn-sm" href="'+esc(catalogUrl("task",{workspace:workspaceId,task:x.task_id}).href)+'">打开任务</a></span>'
          ]),"暂无待分派委派")+'</div></div></details>';
        region.querySelector(".workbench-view-heading")?.after(block);
        const rail=region.querySelector("#av-grid .projects-agent-rail"),scroll=rail?.querySelector(".agent-view-scroll");
        if(scroll){
          const button=document.createElement("button");
          button.type="button";button.className="btn btn-outline-warning btn-sm text-start m-2";
          button.textContent="Tester Leader · 等待分派（"+waiting.length+"）";
          button.onclick=()=>{const d=block.querySelector("details");if(d){d.open=true;d.querySelector("summary").focus();}};
          scroll.before(button);
        }
        return;
      }
      block.innerHTML='<details class="task-delegation-details" open><summary class="task-delegation-summary"><span>调度委派与 Leader 评估</span><span class="badge bg-secondary-lt">'+rows.length+'</span></summary><div class="card-body pt-2">'+
        (rows.map(renderDelegationDetail).join("")||'<p class="text-secondary small mb-0">暂无可见委派记录。</p>')+"</div></details>";
    }catch{if(isTask&&current())block.innerHTML='<div class="card-body text-secondary small">无法读取委派进度，请刷新核对当前权限。</div>';}
  }
  function filterNodeRows(value){
    const search=region.querySelector("#node-search");
    search?.closest(".card")?.querySelectorAll("tbody tr").forEach(row=>{
      row.hidden=!row.textContent.toLowerCase().includes(value.trim().toLowerCase());
    });
  }
  region.addEventListener("input",e=>{
    if(e.target.id==="node-search"&&projectNodesView)filterNodeRows(projectNodesView.search=e.target.value);
  });
  function nodeLoad(row){
    const scope=row.state==="revoked"?"已撤销":({workspace:"空间共享",project:"存量节点，等待新版 Inspector 核验授权与隔离能力"})[row.registration_scope];
    return scope?'<div class="form-hint">'+scope+' · 优先级 '+esc(row.priority??"—")+' · 占用 '+esc(row.occupied??"—")+' / '+esc(row.capacity??"—")+'</div>':"";
  }
  function projectNodesDirectory(project) {
    const view=projectNodesView;
    const refresh='<button type="button" id="project-nodes-refresh" class="btn btn-outline-secondary" data-project-nodes-action="refresh">刷新</button>';
    if(!view||!projectNodesCurrent(view)||view.loading) return executionNodeCard("可用执行机",'<p role="status">正在读取项目执行机…</p>');
    if(view.problem&&!view.data) return executionNodeCard("可用执行机",'<p role="alert">'+esc(view.problem)+'</p>'+refresh);
    const data=view.data,editing=view.editing;
    const origin=catalogUrl("execution-nodes",{workspace:project.workspace_id,execution_project:project.id});
    const toolbar='<div class="cluster mb-3">'+(data.empty_reason!=="node_visibility_restricted"?
      '<a class="btn btn-outline-secondary" href="'+esc(origin.href)+'">运行监督中的执行机</a>':"")+
      (editing?"":refresh)+(data.can_manage&&!editing?'<button type="button" id="project-nodes-edit" class="btn btn-primary" data-project-nodes-action="edit">编辑候选和默认机</button>':"")+'</div>';
    const text=data.mode==="automatic"?"自动选用空间共享及本项目专用执行机。旧项目凭证仅限原授权项目。":"候选范围：只从本项目清单中选择。";
    const reportedReason=projectNodesReasons[data.empty_reason];
    const hint=reportedReason||(data.mode==="explicit"&&!view.selected.size&&!editing?"当前项目已启用候选清单，清单为空。":"");
    const auto=view.mode==="automatic",rolesList=["test-leader","test-worker","test-auditor"];
    const rows=data.nodes.map((node,index)=>{
      const name=node.node_name||node.node_id;
      
      const capabilities=(node.capabilities||[]).map(capability=>executionCapabilities[capability]||capability);
      const free=Number.isSafeInteger(node.free_slots)?'<div class="form-hint">剩余容量 '+node.free_slots+'</div>':"";
      const reason=projectNodesReasons[node.reason]||({capacity_full:"容量已满",capacity_available:"有剩余容量"})[node.reason]||node.reason;
      const assignment=node.configured?(node.node_id===data.default_node_id?"候选 · 默认":"候选"):
        (auto&&node.selectable?"自动选用":"未加入");
      const choice=editing&&!auto?'<label class="form-check"><input type="checkbox" class="form-check-input" name="candidate" id="project-node-'+index+
        '" value="'+esc(node.node_id)+'"'+(view.selected.has(node.node_id)?" checked":"")+
        (!node.configured&&!node.selectable?" disabled":"")+'> 作为候选<span class="visually-hidden"> '+esc(name)+'</span></label>':esc([assignment,...rolesList.filter(k=>data.role_defaults?.[k]===node.node_id).map(k=>executionRoles[k]+"默认"),node.node_id===data.default_node_id&&!node.configured?"项目默认":""].filter(Boolean).join(" · "));
      return [esc(name)+nodeLoad(node)+'<div class="form-hint">'+esc(node.node_id)+'</div>',
        "按任务分配"+'<div class="form-hint">'+esc(capabilities.join("、")||"未登记能力")+'</div>',
        esc(projectNodesStates[node.state]||(node.state==="busy"?"部分占用":"状态待核实"))+free+(reason?'<div class="form-hint">'+esc(reason)+'</div>':""),choice];
    });
    const search='<label class="mb-2">搜索执行机名称或状态<input type="search" class="form-control" id="node-search" value="'+esc(view.search)+'"></label>';
    const table=listing(["执行机","执行能力","当前状态","项目候选"],rows,hint||"当前项目没有可展示的执行机。","项目执行机");
    const count=data.nodes.filter(candidate).length;
    function candidate(n){return auto?n.selectable||n.configured:view.selected.has(n.node_id)}
    function preference(role,label){
      const id=role?view.preferences[role]:view.defaultNode;
      const options=data.nodes.filter(n=>n.node_id===id||candidate(n)&&n.selectable);
      return '<label>'+label+'<select class="form-select" id="project-nodes-'+(role||"default")+'" data-pref="'+role+'"><option value="">'+(role?"沿用项目默认":"自动选择")+'</option>'+
        options.map(n=>'<option value="'+esc(n.node_id)+'"'+(n.node_id===id?' selected':'')+'>'+esc(n.node_name||n.node_id)+'</option>').join("")+
        (id&&!options.some(n=>n.node_id===id)?'<option selected value="'+esc(id)+'">原引用不可用</option>':"")+'</select></label>';
    }
    const changed=rolesList.filter(k=>(view.preferences[k]||"")!==(data.role_defaults?.[k]||"")).map(k=>executionRoles[k]||k);
    if(view.defaultNode!==(data.default_node_id||""))changed.unshift("项目默认");
    const editor='<form id="project-nodes-form"><fieldset'+(view.saving?" disabled":"")+'><div class="cluster">'+
      '<label>执行机选用方式<select class="form-select" id="node-mode"><option value="automatic">自动选用</option><option value="explicit" '+(!auto?"selected":"")+'>指定选用</option></select></label>'+
      (auto?"":'<label><input type="checkbox" id="node-all" '+(data.nodes.some(n=>n.selectable)&&data.nodes.every(n=>!n.selectable||candidate(n))?"checked":"")+'> 全选可选节点</label>')+
      '</div>'+table+'<div class="cluster">'+preference("","项目默认")+rolesList.map(k=>preference(k,executionRoles[k]||k)).join("")+
      '</div><p role="status">候选 '+count+' 台 · 默认变更 '+esc(changed.join("、")||"无")+
      (!auto&&!count?" · 当前无候选，可切回自动选用。":"")+" 移除不影响已开始的尝试和历史。</p>"+
      '<div class="cluster"><button class="btn btn-primary" type="submit">'+(view.saving?"正在保存…":"保存")+'</button>'+
      '<button type="button" class="btn btn-outline-secondary" data-project-nodes-action="cancel">取消</button></div></fieldset></form>';
    queueMicrotask(()=>filterNodeRows(view.search));
    return executionNodeCard("可用执行机",toolbar+search+'<p>'+text+'</p>'+
      (hint&&rows.length?'<p class="form-hint">'+esc(hint)+'</p>':"")+
      (view.message?'<p role="status">'+esc(view.message)+'</p>':"")+
      (view.problem?'<p role="alert">'+esc(view.problem)+'</p>':"")+(editing?editor:table));
  }
  region.addEventListener("click",event=>{
    const action=event.target.closest("[data-project-nodes-action]")?.dataset.projectNodesAction;
    const view=projectNodesView;
    if(!action||!view||!projectNodesCurrent(view)||view.saving) return;
    if(action==="refresh"){
      void loadProjectNodes(selectedProject(),{focus:"project-nodes-refresh"});
      return;
    }
    if(!view.data?.can_manage) return;
    useProjectNodes(view,view.data);
    view.editing=action==="edit";
    view.problem="";
    view.message="";
    display();
    document.getElementById(view.editing?"project-nodes-default":"project-nodes-edit")?.focus({preventScroll:true});
  });
  region.addEventListener("change",event=>{
    const control=event.target,view=projectNodesView;
    if(!control.closest("#project-nodes-form")||!view||!projectNodesCurrent(view)||!view.editing) return;
    if(control.id==="node-mode"){
      view.mode=control.value;
      if(view.mode==="explicit")view.selected=new Set(view.data.nodes.filter(n=>n.selectable||n.configured).map(n=>n.node_id));
    }else if(control.id==="node-all"){
      view.selected=new Set(control.checked?view.data.nodes.filter(n=>n.selectable).map(n=>n.node_id):[]);
    }else if(control.hasAttribute("data-pref")){
      if(!control.dataset.pref)view.defaultNode=control.value;
      else if(control.value)view.preferences[control.dataset.pref]=control.value;
      else delete view.preferences[control.dataset.pref];
    }else if(control.checked) view.selected.add(control.value);
    else {
      view.selected.delete(control.value);
      if(view.defaultNode===control.value) view.defaultNode="";
    }
    if(view.mode==="explicit"){
      if(!view.selected.has(view.defaultNode))view.defaultNode="";
      for(const [role,id] of Object.entries(view.preferences))if(!view.selected.has(id))delete view.preferences[role];
    }
    display();
    document.getElementById(control.id)?.focus({preventScroll:true});
  });
  region.addEventListener("submit",async event=>{
    if(event.target.id!=="project-nodes-form") return;
    event.preventDefault();
    const view=projectNodesView;
    if(!view||!projectNodesCurrent(view)||!view.editing||!view.data.can_manage||view.saving) return;
    const project=selectedProject();
    const payload={expected_version:view.data.version,mode:view.mode,role_defaults:view.preferences,node_ids:view.mode==="automatic"?[]:[...view.selected],default_node_id:view.defaultNode||null};
    view.saving=true;
    view.problem="";
    display();
    try {
      await request(view.path,payload,undefined,view.controller.signal,"PUT");
      if(projectNodesCurrent(view)) await loadProjectNodes(project,{message:"项目执行机配置已保存。",focus:"project-nodes-edit"});
    } catch(error) {
      if(!projectNodesCurrent(view)) return;
      if(error.status===409){
        await loadProjectNodes(project,{message:"配置已变化，已重新读取。请按最新配置重新编辑。",focus:"project-nodes-edit"});
        return;
      }
      if([401,403].includes(error.status)){
        await loadProjectNodes(project,{message:"当前身份已无法保存。",focus:"project-nodes-refresh"});
        return;
      }
      view.problem=projectNodesProblem(error);
    } finally {
      if(projectNodesCurrent(view)){
        view.saving=false;
        display();
        document.querySelector("#project-nodes-form button[type=submit]")?.focus({preventScroll:true});
      }
    }
  });
  function knowledgeContext() {
    if(engineeringMode||!workspaceId||!accountIdentity?.principal_id) return null;
    const search=new URLSearchParams(location.search);
    const project=knowledgeProjectRoute()?selectedProject():null;
    if(!project&&route()!=="assets"&&!knowledgeRunnerRoute()) return null;
    const scope={workspace_id:workspaceId};
    if(project) scope.project_id=project.id;
    if(knowledgeRunnerRoute()){
      if(search.get("runner_project")) scope.project_id=search.get("runner_project");
      return {mode:"runner",scope,node:search.get("runner_node"),runner:search.get("runner_id")};
    }
    const filters={};
    for(const [source,target] of [["ks_q","q"],["ks_category","category"],["ks_category_id","category_id"],["ks_mode","mode"],["ks_status","status"]]){
      if(search.get(source)) filters[target]=search.get(source);
    }
    if(filters.category_id) delete filters.category;
    return {mode:project?"project":"workspace",scope,filters};
  }
  const knowledgeKey=context=>JSON.stringify([accountIdentity?.principal_id,context]);
  function clearKnowledgeView() {
    knowledgeView?.controller?.abort();
    knowledgeView=null;
  }
  function currentKnowledgeView(view) {
    const context=knowledgeContext();
    return Boolean(context&&knowledgeView===view&&!view.controller.signal.aborted&&view.key===knowledgeKey(context));
  }
  function knowledgeAction(action,label,id="") {
    return '<button type="button" id="'+esc("knowledge-"+action+"-"+id)+'" class="btn btn-outline-secondary"'+
      ' data-knowledge-action="'+esc(action)+'" data-knowledge-id="'+esc(id)+'">'+esc(label)+'</button>';
  }
  const knowledgePanel=(title,content)=>panel(title,content).replace('class="card"','class="card workbench-directory knowledge-view-card"');
  async function loadKnowledgeView({force=false,more=false}={}) {
    const context=knowledgeContext();
    if(!context) return;
    const key=knowledgeKey(context);
    const previous=knowledgeView?.key===key?knowledgeView:null;
    if((!force&&!more&&previous)||(more&&!previous?.data?.next_after)) return;
    const opener=document.activeElement?.id;
    const controller=new AbortController();
    const view={key,context,controller,loading:true,data:more?previous.data:null,categoriesOpen:previous?.categoriesOpen===true};
    knowledgeView?.controller?.abort();
    knowledgeView=view;
    display();
    const fetchData=(path,params)=>request(path+"?"+new URLSearchParams(params),undefined,undefined,controller.signal);
    try {
      if(context.mode==="runner"){
        const nodes=await fetchData("/v1/workbench/execution-nodes",context.scope);
        view.runners=projectRows(nodes?.nodes).filter(item=>typeof item.runner_id==="string"&&item.runner_id);
        const selected=view.runners.find(item=>item.runner_id===context.runner&&(!context.node||item.node_id===context.node));
        if(context.runner&&context.node&&!selected){
          view.problem="当前实例不属于这台可见执行机。";
        } else if(context.runner){
          view.data=await fetchData("/v1/workbench/runner-knowledge",{...context.scope,runner_id:context.runner,
            ...(more?{after:previous.data.next_after}:{})});
        }
      }else{
        view.data=await fetchData(knowledgeRouter,{...context.scope,...context.filters,...(more?{after:previous.data.next_after}:{})});
        if(context.mode==="project"){
          try {view.inheritance=await fetchData("/v1/workbench/knowledge-inheritance",context.scope);}
          catch(error){if(!controller.signal.aborted) view.inheritanceProblem=[403,404].includes(error.status)?
            "当前身份无法查看继承设置。":"暂时无法读取继承设置。";}
        }
      }
      if(more&&view.data) view.data.items=[...projectRows(previous.data.items),...projectRows(view.data.items)];
    }catch(error){
      if(controller.signal.aborted) return;
      view.problem=[403,404].includes(error.status)?"当前范围不存在或不可查看。":"暂时无法读取，请重试。";
      view.data=null;
    }finally{
      if(currentKnowledgeView(view)){
        view.loading=false;
        display();
        if(!dialog.open&&opener?.startsWith("knowledge-")) document.getElementById(opener)?.focus({preventScroll:true});
      }
    }
  }
  const knowledgeSelect=(id,label,values,value="",name=id)=>'<div><label for="'+id+'" class="form-label">'+label+'</label>'+
    '<select class="form-select" id="'+id+'" name="'+name+'">'+Object.entries(values).map(([key,text])=>
      '<option value="'+esc(key)+'"'+(key===value?" selected":"")+'>'+esc(text)+'</option>').join("")+'</select></div>';
  const customKnowledgeCategoryKey=id=>"custom:"+id;
  const selectedKnowledgeCategoryId=key=>key.startsWith("custom:")?existingId(key.slice(7)):null;
  function knowledgeCategoryChoices(rows,{includeInactive=false,current=null}={}) {
    const options={...knowledgeCategories};
    for(const row of rows){
      if(row.active||includeInactive||row.id===current?.category_id){
        options[customKnowledgeCategoryKey(row.id)]=row.name+(row.active?"":"（已停用）");
      }
    }
    if(current?.category_id&&current.category_name){
      const key=customKnowledgeCategoryKey(current.category_id);
      options[key]??=current.category_name;
    }
    return options;
  }
  // Knowledge definitions and read-only case facts share a scope, never a cache across scopes.
  let checklist=null;
  const clText=value=>value==null||value===""?"—":typeof value==="object"?JSON.stringify(value):String(value);
  const clButton=(action,label,id="",active=false)=>'<button type="button" class="btn btn-sm '+(active?"btn-primary":"btn-outline-secondary")+
    '" data-cl-action="'+action+'" data-cl-id="'+esc(id)+'">'+esc(label)+'</button>';
  const clSelect=(name,label,choices,value)=>'<label>'+esc(label)+'<select class="form-select" name="'+esc(name)+'">'+
    choices.map(([id,text])=>'<option value="'+esc(id)+'"'+(String(value)===String(id)?" selected":"")+'>'+esc(text)+'</option>').join("")+'</select></label>';
  const clField=(key,label,value="",required=true)=>'<label>'+esc(label)+'<input class="form-control" name="'+esc(key)+'" value="'+esc(value??"")+'"'+(required?" required":"")+'></label>';
  const clModes={reference:"直接引用",git:"Git 同步",dynamic:"动态查询"};
  const clStates=["已获取","待获取","待确认","存在冲突","不适用"];
  function clContext(){
    if(!region.querySelector("#cl-panel")) return null;
    const obs=observationContext(),knowledge=obs?null:knowledgeContext();
    if(!obs&&!knowledge) return null;
    const {project,task}=obs?.scope||{project:knowledge.scope.project_id};
    const params=new URLSearchParams();
    if(project) params.set("project",project);
    if(task) params.set("task",task);
    const path="/v1/workbench/workspaces/"+encodeURIComponent(workspaceId)+"/checklist"+(params.size?"?"+params:"");
    return {path,project,task,agent:!!obs,key:JSON.stringify([accountIdentity.principal_id,path,project,task,!!obs])};
  }
  const clCurrent=v=>v===checklist&&clContext()?.key===v.key;
  function clearChecklist(){
    checklist?.controller?.abort();
    document.getElementById("cl-drawer")?.close();
    checklist=null;
  }
  function syncChecklist(force=false){
    const ctx=clContext();
    if(!ctx||ctx.key!==checklist?.key){
      clearChecklist();
      if(!ctx) return;
      checklist={...ctx,tab:ctx.agent?"logs":"sources",page:0,q:"",status:"",activity:""};
      force=true;
    }
    clRender(checklist);
    if(force) void clRead(checklist);
  }
  async function clRead(v){
    if(!clCurrent(v)) return;
    v.controller?.abort();
    const controller=v.controller=new AbortController();
    try {
      const data=await request(v.path,undefined,undefined,controller.signal);
      if(!clCurrent(v)||controller.signal.aborted) return;
      if(JSON.stringify(v.data)===JSON.stringify(data)&&!v.error) return;
      if(v.agent||v.data?.can_manage&&!data.can_manage||v.data?.sources.some(s=>!data.sources.some(t=>s.source_id===t.source_id&&(!s.available||t.available)))||
        v.data?.capabilities.some(c=>!data.capabilities.some(t=>c.reference===t.reference&&c.kind===t.kind))) document.getElementById("cl-drawer")?.close();
      v.data=data;v.error="";
    }catch(e){
      if(!clCurrent(v)||controller.signal.aborted) return;
      document.getElementById("cl-drawer")?.close();
      v.data=null;v.error=[401,403,404].includes(e.status)?"当前身份无权查看或范围已失效。":"暂时无法读取信息清单，请重试。";
    }
    clRender(v);
  }
  function clWatch(){
    const v=checklist;
    if(v&&clCurrent(v)&&!document.hidden&&v.tab!=="logs") void clRead(v);
  }
  window.addEventListener("focus",clWatch);
  document.addEventListener("visibilitychange",clWatch);
  setInterval(clWatch,10000);
  function clCases(v){
    return (v.data.cases||[]).filter(c=>(!v.task||String(c.task_id)===String(v.task))&&
      (!v.project||(v.project==="__direct__"?!c.project_id&&c.task_id:v.project==="__unassigned__"?!c.project_id&&!c.task_id:c.project_id===v.project)));
  }
  function clAvailability(s){
    if(!s.available) return "不可用 · 请核对访问能力或仓库版本";
    if(s.mode==="reference"&&!s.capability_kind) return "可引用 · 未核实正文";
    return "可匹配 · 连接状态另查";
  }
  function clChanges(prev,next){
    const labels={name:"模板名称",kind:"类别",trigger:"选择依据",item_revision:"字段修订",required_level:"必要性",
      required_for:"适用阶段",activity:"活动",applies_when:"适用条件",missing_action:"缺失影响",resume_when:"恢复条件"};
    const rows=[];
    const compare=(id,a,b,keys)=>{
      for(const k of keys) if(k!=="item_id"&&a?.[k]!==b?.[k])
        rows.push([esc(id),esc(labels[k]||k),esc(clText(a?.[k])),esc(clText(b?.[k]))]);
    };
    compare("模板",prev,next,["name","kind","trigger"]);
    const left=new Map((prev?.rules||[]).map(r=>[r.item_id,r]));
    const right=new Map(next.rules.map(r=>[r.item_id,r]));
    for(const id of new Set([...left.keys(),...right.keys()])){
      const a=left.get(id),b=right.get(id);
      compare(id+(!a?" · 新增":!b?" · 移除":""),a,b,new Set([...Object.keys(a||{}),...Object.keys(b||{})]));
    }
    return listing(["对象","变更项","当前生效","发布后"],rows,"未发现属性差异。","发布差异");
  }
  function clRender(v){
    if(!clCurrent(v)) return;
    const mount=region.querySelector("#cl-panel"),d=v.data;
    const original=region.querySelector(v.agent?".agent-observation-records":"#cl-catalog");
    const showOriginal=v.tab===(v.agent?"logs":"sources");
    if(original) original.hidden=!showOriginal;
    if(!v.agent) for(const slot of region.querySelectorAll("[data-cl-offer]")){
      const src=d?.sources.find(s=>String(s.source_id)===slot.dataset.clOffer);
      slot.innerHTML=src?clButton("source","可提供信息 ("+src.fields.length+")",src.source_id)+
        '<small>'+esc(src.fields.join("、"))+(src.available?"":" · 待核验")+'</small>':"";
    }
    const tabs=v.agent?[["logs","工作记录"],["case","信息清单"]]:[["sources","知识源"],["dictionary","信息清单"],["mapping","可提供信息"]];
    const nav=tabs.map(([id,title])=>clButton("tab",title,id,v.tab===id||id==="dictionary"&&v.tab==="templates")).join("");
    let content="";
    if(!showOriginal){
      if(!d) content='<p role="status">'+esc(v.error||"正在读取…")+'</p>';
      else {
        const cases=v.agent?clCases(v):[],c=cases.find(x=>String(x.case_id)===v.caseId)||cases[0];
        v.caseId=c?String(c.case_id):"";
        if(v.agent&&!c) content=empty("当前范围暂无可查看的办件清单。");
        else {
          const isDict=v.tab==="dictionary",isTpl=v.tab==="templates",isMap=v.tab==="mapping";
          const tracked=c?.items.filter(x=>x.tracked!==false);
          const list=c?(v.allFields?c.items:tracked):isDict?d.dictionary:isTpl?[...(d.drafts||[]).map(t=>({...t,isDraft:true})),...d.templates]:d.sources;
          const names=new Map(d.dictionary.map(f=>[f.id,f.name]));
          const describe=s=>(s.fields||[]).map(id=>names.get(id)||id).join("、");
          const refs=id=>d.templates.filter(t=>t.rules.some(r=>r.item_id===id));
          const providers=id=>d.sources.filter(s=>s.fields.includes(id));
          const q=v.q.trim().toLowerCase();
          const rows=list.map((item,i)=>({item,i})).filter(({item:x})=>
            (!v.status||(c?x.status:x.mode)===v.status)&&(!isMap||!v.availability||(x.available?"yes":"no")===v.availability)&&(!v.activity||clText(x.activity)===v.activity)&&
            (!q||[x.id,x.field_id,x.name,x.meaning,x.category,x.path,x.label,x.object_key,x.value,x.activity,x.status,x.trigger,x.address,
              ...(isMap?[describe(x),x.capability_kind,d.capabilities.find(k=>k.kind===x.capability_kind&&k.reference===x.capability_ref)?.name,...x.fields]:[])].some(t=>t!=null&&clText(t).toLowerCase().includes(q))));
          const size=12,pages=Math.max(1,Math.ceil(rows.length/size));
          v.page=Math.min(pages-1,Math.max(0,v.page));
          if(c) {
            content+='<div class="cl-controls">'+clSelect("case","办件",cases.map(x=>[x.case_id,"受理 "+(x.case_uuid||x.case_id)+" · "+(x.task_id?"任务 "+(x.task_uuid||x.task_id):"未建单")]),c.case_id)+
              '<div><b>版本 '+esc(c.version)+' · '+esc((c.templates||[]).join("、"))+'</b><div>'+esc(c.reason||"暂未返回选择依据")+'</div></div></div>'+
              '<div class="cl-controls">'+clButton("subset","本次跟踪 "+tracked.length,"tracked",!v.allFields)+clButton("subset","全部信息项 "+c.items.length,"all",v.allFields)+'</div>'+
              '<div class="cl-controls">'+["",...clStates].map(s=>clButton("state",(s||"全部")+" "+list.filter(x=>!s||x.status===s).length,s,v.status===s)).join("")+'</div>';
          } else if(!isMap) {
            content+='<div class="cl-controls">'+clButton("tab","信息项字典","dictionary",isDict)+clButton("tab","清单模板","templates",isTpl)+
              (d.can_manage&&!v.project?(isTpl?clButton("template","新建模板"):clButton("field","新建信息项")):"")+
              '<small>配置版本 '+esc(d.version)+' · '+esc(v.project||"工作空间")+'</small></div>';
          }else content+='<p>只显示当前范围内的来源声明。连接状态和办件实际采用情况分别记录。</p>';
          content+='<form id="cl-search" class="cl-controls"><label>搜索<input name="q" type="search" class="form-control" value="'+esc(v.q)+
            '" placeholder="'+(c?"名称、值或活动":isMap?"名称、能力或可提供项":"名称、编号或定义")+'"></label>'+
            (c?clSelect("activity","活动",[["","全部活动"],...[...new Set(list.map(x=>clText(x.activity)))].map(a=>[a,a])],v.activity):
              isMap?clSelect("mode","获取方式",[["","全部方式"],...Object.entries(clModes)],v.status)+clSelect("availability","来源可用性",[["","全部"],["yes","可匹配或引用"],["no","不可用"]],v.availability):"")+
            '<button class="btn btn-primary" type="submit">筛选</button>'+clButton("clear","清除")+
            '<span role="status">匹配 '+rows.length+' / '+list.length+' 项</span></form>';
          const headers=c?["信息项","适用对象","状态","取值","活动","影响","操作"]:isDict?["编号","名称与定义","分类","类型","修订","模板","来源","操作"]:
            isTpl?["模板","适用条件","来源","版本","引用项","状态","操作"]:["知识源","获取方式","可提供信息","访问能力","修订","操作"];
          content+=listing(headers,rows.slice(v.page*size,(v.page+1)*size).map(({item:x,i})=>{
            if(c) return [esc(x.label)+'<small>'+esc(x.field_id)+(x.tracked===false?" · 未跟踪":"")+(x.temporary?" · 仅本件":"")+'</small>',esc(x.object_key),'<span class="cl-state" data-status="'+esc(x.status)+'">'+esc(x.status)+'</span>'+(['I057','I058'].includes(x.field_id)&&x.information_state?'<small>信息情况 · '+esc(x.information_state)+(x.field_id==='I057'?' · '+esc(({unknown:'版本未知',specific:'指定版本',any:'不限定版本',deployed:'沿用当前部署',url:'按链接探索',future:'尚未构建',fix_pending:'修复待部署',comparison:'待补对比对象'})[x.version_policy]||'未指定策略'):'')+'</small>':''),
              esc(clText(x.value)),esc(clText(x.activity)),esc(clText(x.impact)),clButton("view","查看",c.items.indexOf(x))];
            if(isDict) return [esc(x.id),esc(x.name)+'<small>'+esc(x.meaning)+'</small>',esc(x.category),esc(x.type),esc(x.revision)+(x.active===false?" · 已停用":""),refs(x.id).length,providers(x.id).length,
              clButton("field","查看",x.id)+clButton("priority","来源映射",x.id)];
            if(isTpl){
              const n=d.conflicts.filter(r=>r.template_id===x.id).length;
              return [esc(x.name)+'<small>'+esc(x.id)+'</small>',esc(x.trigger),esc(x.origin||x.kind),esc(x.revision),x.rules.length,
                x.isDraft?"草稿":n?"冲突 "+n:"生效",clButton(x.isDraft?"draft":"template","查看规则",x.id)+(d.can_manage&&x.isDraft?clButton("publish","发布",x.id):"")+
                (v.project&&d.can_manage&&!x.isDraft&&(n||x.origin==="project")?clButton("inherit","恢复继承",x.id):"")];
            }
            return [esc(x.name)+(x.inherited?" · 继承":""),esc(clModes[x.mode]||x.mode),esc(describe(x)||"未声明"),esc(x.capability_kind||"未关联")+'<small>'+esc(clAvailability(x))+'</small>',esc(x.source_revision),clButton("source",d.can_manage&&!x.inherited?"调整":"查看",x.source_id)];
          }),"没有匹配项。","信息清单")+
          '<div class="cl-controls">'+(v.page?clButton("page","上一页",v.page-1):"")+'<span>第 '+(v.page+1)+' / '+pages+' 页</span>'+(v.page+1<pages?clButton("page","下一页",v.page+1):"")+'</div>';
        }
      }
    }
    mount.innerHTML='<nav class="cl-controls" aria-label="信息清单切换">'+nav+(showOriginal?"":clButton("refresh","刷新"))+'</nav>'+content;
  }
  function clEditor(v,opener,action,id){
    const d=v.data,manage=d.can_manage,scope=v.project||"工作空间";
    const drawer=document.createElement("dialog");
    drawer.className="agent-observation-drawer cl-drawer";
    drawer.id="cl-drawer";
    drawer.setAttribute("aria-labelledby","cl-title");
    let title,body="",save,submit="保存",addRule,conflicts=[];
    const rulesFor=id=>d.templates.filter(t=>t.rules.some(r=>r.item_id===id)).map(t=>t.name);
    if(action==="view"){
      const c=clCases(v).find(x=>String(x.case_id)===v.caseId),x=c?.items[Number(id)];
      if(!x) return;
      title=x.label;
      body=terms([["受理编号",c.case_uuid||c.case_id],["信息项",x.field_id],["对象",x.object_key],["状态",x.status],[x.status==="已获取"?"采用值":"候选值",clText(x.value)],
        ["活动",clText(x.activity)],["影响",clText(x.impact)],["依据",clText(x.reason)],["模板选择",clText(c.reason)],
        ["配置版本",c.config_version],["原问题",x.question_id?"#"+x.question_id:"未记录"],["跟踪范围",x.tracked===false?"未跟踪":"本次跟踪"]])+
        '<h3>来源与读取记录</h3>'+listing(["来源","修订","记录","值","读取状态","采用情况"],(x.sources||[]).flatMap(s=>
          (s.results?.length?s.results:[{}]).map(r=>[esc(s.name)+(s.source_id?'<small>#'+esc(s.source_id)+" · "+esc(clModes[s.mode]||s.mode)+"</small>":""),esc(s.revision),esc(clText(r.record)),esc(clText(r.value)),
            esc(({candidate:"候选",applicable:"适用",empty:"无结果",failed:"失败"})[r.status]||r.status||"无读取记录"),r.adopted===true?"已采用":r.adopted===false?"未采用":"—"])),"未返回授权来源。","来源记录")+
        '<h3>活动规则</h3>'+listing(["模板","修订","阶段","恢复条件"],(x.rules||[]).map(r=>[esc(r.name),esc(r.revision),esc(r.rule?.required_for),esc(r.rule?.resume_when)]),"暂无活动规则。","活动规则")+
        (x.event_id?clButton("decision","查看决策 #"+x.event_id,x.event_id):"");
    }else if(action==="field"){
      const f=d.dictionary.find(x=>x.id===id)||{};
      title=id?"信息项 · "+id:"新建信息项";
      body=terms([["修订",f.revision||"新建时分配标识"],["引用模板",rulesFor(id).join("、")||"暂无"]])+
        clField("name","名称",f.name)+clField("meaning","定义",f.meaning)+clField("type","值类型",f.type||"string")+
        clField("path","字段路径",f.path)+clField("category","分类",f.category)+clSelect("active","登记状态",[[1,"启用"],[0,"停用"]],f.active===false?0:1);
      if(manage&&!v.project) save=fd=>({action,field:{...(id?{id}:{}),...Object.fromEntries(fd),active:fd.get("active")==="1"}});
    }else if(action==="source"){
      const s=d.sources.find(x=>String(x.source_id)===id);
      if(!s) return;
      title="可提供信息 · "+s.name;
      const caps=s.mode==="git"?[]:d.capabilities.filter(c=>c.selectable!==false||c.repository);
      body=terms([["来源修订",s.source_revision],["归属",s.inherited?"继承":scope],["来源可用性",clAvailability(s)]])+
        clSelect("mode","获取方式",Object.entries(clModes).filter(([k])=>(s.mode==="git")===(k==="git")),s.mode)+
        '<label>搜索访问能力<input type="text" class="form-control" id="cl-cap-query" placeholder="名称、类型或所属范围"></label><small role="status" id="cl-cap-count"></small>'+
        clSelect("cap","已登记访问能力" ,[["","未关联"],...caps.map((x,i)=>[i,x.kind+" · "+x.name+" · "+(x.project||"工作空间")+(x.selectable===false?" · 待读取授权":"")])],
          caps.findIndex(x=>x.kind===s.capability_kind&&x.reference===s.capability_ref))+
        clSelect("repo","依赖仓库",[["","无"],...d.sources.filter(x=>x.mode==="git"&&x!==s).map(x=>[x.source_id,x.name])],s.repository_id)+
        '<p>仅声明来源能力。实际取值仍需核实访问权、对象和适用版本。</p><div class="cl-fields">'+
        d.dictionary.filter(x=>x.active!==false||s.fields.includes(x.id)).map(x=>'<label><input type="checkbox" name="field" value="'+esc(x.id)+'"'+
          (s.fields.includes(x.id)?" checked":"")+'> '+esc(x.id+" "+x.name)+'</label>').join("")+'</div>';
      if(manage&&!s.inherited) save=fd=>{
        const cap=caps[fd.get("cap")];
        return {action,source_id:s.source_id,source_revision:s.source_revision,fields:fd.getAll("field"),mode:fd.get("mode"),
          ...(cap?{capability_kind:cap.kind,capability_ref:cap.reference}:{}),...(fd.get("mode")==="reference"&&fd.get("repo")?{repository_id:Number(fd.get("repo"))}:{})};
      };
    }else if(action==="priority"){
      const sources=d.sources.filter(x=>x.fields.includes(id)),selected=d.priorities.find(x=>x.item_id===id);
      title="来源映射 · "+id;
      body=terms([["可提供来源",sources.map(x=>x.name+(x.available?"":"（当前不可用）")).join("、")||"暂无"],["范围",scope]])+
        clSelect("source","优先来源",[["","自主匹配"],...sources.filter(x=>x.available).map(x=>[x.source_id,x.name])],selected?.source_id);
      if(manage) save=fd=>({action,item_id:id,source_id:Number(fd.get("source"))||null});
    }else {
      const t=(["publish","draft"].includes(action)?d.drafts:d.templates).find(x=>x.id===id)||{rules:[]};
      conflicts=d.conflicts.filter(x=>x.template_id===id);
      title=({publish:"发布模板",inherit:"恢复继承"})[action]||t.name||"新建模板";
      body=terms([["作用域",scope],["版本",t.revision||"新建"]])+conflicts.map((r,i)=>{
        const impact=r.impact||{};
        const manual=r.property!=="item_revision"&&[r.parent,r.local].every(x=>typeof x==="string");
        const labels={name:"模板名称",kind:"类别",trigger:"选择依据",required_level:"必要性",required_for:"适用阶段",activity:"活动",applies_when:"适用条件",missing_action:"缺失影响",resume_when:"恢复条件",item_revision:"字段修订"};
        const choices=r.property==="required_level"?["HARD","SOFT","OPTIONAL"]:r.property==="required_for"?["TASK_CREATION","HANDOFF","PLANNING","EXECUTION","JUDGMENT"]:null;
        return '<section class="cl-conflict"><h3 class="h4">'+esc((r.item_id||"模板")+" · "+(labels[r.property]||r.property))+'</h3>'+
          terms([["原继承值",clText(r.base)],["上级当前值",clText(r.parent)],["本地值",clText(r.local)],
            ["影响范围",[scope,impact.activity,impact.required_for,impact.missing_action].filter(Boolean).join(" · ")]])+
          (manage&&action==="template"?'<label>处理方式<select class="form-select" data-ks-choice><option value="">稍后处理</option><option value="local">保留本地值</option><option value="parent">采用上级值</option>'+
          (manual?'<option value="manual">手动合并</option>':"")+'</select></label>'+
          (manual?'<label hidden>合并后的值'+(choices?'<select data-ks-value class="form-select">'+choices.map(c=>'<option'+(r.local===c?" selected":"")+'>'+c+'</option>').join("")+'</select>':
            '<input class="form-control" data-ks-value value="'+esc(r.local)+'">')+'</label>':"")+
          '<small>仅处理本项并立即生效，已冻结任务保持原快照。请先保存其他编辑。</small><button type="button" class="btn btn-outline-primary" data-ks-resolve="'+i+'" disabled>应用本项</button>':"")+'</section>';
      }).join("");
      if(["publish","inherit"].includes(action)){
        const prev=d.templates.find(x=>x.id===id);
        const delta=t.rules.filter(x=>JSON.stringify(x)!==JSON.stringify(prev?.rules.find(y=>y.item_id===x.item_id)));
        body+='<p>'+esc(t.name)+(action==="inherit"?" 将恢复上级规则。":" 将发布当前草稿。变更或新增项 "+esc(delta.map(x=>x.item_id).join("、")||"无")+
          "，移除项 "+esc(prev?.rules.filter(x=>!t.rules.some(y=>y.item_id===x.item_id)).map(x=>x.item_id).join("、")||"无"))+'。已冻结任务保持原快照。</p>';
        if(action==="publish") body+=clChanges(prev,t);
        submit=title;
        if(manage) save=()=>({action,template_id:id});
      }else{
        submit="保存草稿";
        const levels=[["HARD","必要"],["SOFT","建议"],["OPTIONAL","可选"]];
        const stages=[["TASK_CREATION","建单"],["HANDOFF","交单"],["PLANNING","规划"],["EXECUTION","执行"],["JUDGMENT","判定"]];
        addRule=(x={})=>'<details class="cl-rule"'+(x.item_id?"":" open")+'><summary>'+esc(x.item_id?x.item_id+" · "+(d.dictionary.find(f=>f.id===x.item_id)?.name||"历史字段")+" · "+x.required_level:"新增规则")+'</summary>'+
          clSelect("item_id","信息项",d.dictionary.filter(f=>f.active!==false||f.id===x.item_id).map(f=>[f.id,f.id+" "+f.name]),x.item_id)+
          clSelect("required_level","必要性",levels,x.required_level||"OPTIONAL")+clSelect("required_for","适用阶段",stages,x.required_for||"PLANNING")+
          clField("activity","活动",x.activity)+clField("applies_when","适用条件",x.applies_when)+clField("missing_action","缺失影响",x.missing_action)+
          clField("resume_when","恢复条件",x.resume_when)+(manage?clButton("remove","移除此规则"):"")+'</details>';
        body+=clField("name","模板名称",t.name)+clField("kind","类别",t.kind||"扩展")+clField("trigger","选择依据",t.trigger)+
          '<p>草稿不会用于当前办理。必要项仅适用于依赖该项的活动。</p><div id="cl-rules">'+t.rules.map(addRule).join("")+'</div>'+(manage?clButton("add","添加规则"):"");
        if(manage) save=fd=>{
          const rules=[...drawer.querySelectorAll(".cl-rule")].map(el=>{
            const r=Object.fromEntries([...el.querySelectorAll("input,select")].map(n=>[n.name,n.value]));
            r.item_revision=t.rules.find(x=>x.item_id===r.item_id)?.item_revision??d.dictionary.find(x=>x.id===r.item_id)?.revision;
            return r;
          });
          return {action:"draft",template:{...(id?{id}:{}),name:fd.get("name"),trigger:fd.get("trigger"),kind:fd.get("kind"),rules}};
        };
      }
    }
    drawer.innerHTML='<header><h2 id="cl-title">'+esc(title)+'</h2>'+clButton("close","关闭")+'</header><form class="agent-observation-drawer-body">'+
      body+'<p role="alert"></p>'+(save?'<button class="btn btn-primary" type="submit">'+submit+'</button>':"")+'</form>';
    if(!save) drawer.querySelectorAll("input,select").forEach(n=>n.disabled=true);
    if(action==="source"){
      const mode=drawer.querySelector('[name="mode"]');
      const filter=drawer.querySelector("#cl-cap-query"),cap=drawer.querySelector('[name="cap"]');
      const count=drawer.querySelector("#cl-cap-count");
      filter.disabled=false;
      const options=[...cap.options];
      filter.onkeydown=e=>{if(e.key==="Enter") e.preventDefault();};
      filter.oninput=()=>{
        const needle=filter.value.toLowerCase().trim();
        const matches=options.slice(1).filter(o=>o.text.toLowerCase().includes(needle));
        const selected=cap.selectedOptions[0];
        const keep=selected?.value&&!matches.includes(selected);
        cap.replaceChildren(options[0],...(keep?[selected]:[]),...matches);
        cap.value=selected?.value||"";
        count.textContent="匹配 "+matches.length+" 项"+(keep?" · 已保留当前选择":"");
      };
      filter.oninput();
      const update=()=>{
        drawer.querySelector('[name="repo"]').parentNode.hidden=mode.value!=="reference";
        filter.parentNode.hidden=count.hidden=cap.parentNode.hidden=mode.value==="git";
      };
      mode.onchange=update;update();
    }
    for(const select of drawer.querySelectorAll("[data-ks-choice]")){
      const box=select.closest(".cl-conflict"),value=box.querySelector("[data-ks-value]");
      const apply=box.querySelector("[data-ks-resolve]");
      select.onchange=()=>{
        if(value) value.parentElement.hidden=select.value!=="manual";
        apply.disabled=!select.value;
      };
      apply.onclick=async()=>{
        if(!clCurrent(v)||!select.value) return;
        const r=conflicts[Number(apply.dataset.ksResolve)];
        const error=drawer.querySelector('[role="alert"]');
        const fail=message=>{error.textContent=message;error.scrollIntoView({block:"nearest"});};
        if(select.value==="manual"&&!value?.value.trim()){fail("请输入合并后的值。");return;}
        if(drawer.dataset.edited){fail("其他规则有尚未保存的编辑，请先保存草稿再处理冲突。");return;}
        apply.disabled=true;
        try{
          await request(v.path,{action:"resolve",expected_version:d.version,template_id:id,item_id:r.item_id,property:r.property,choice:select.value,
            ...(select.value==="manual"?{value:value.value.trim()}:{})});
          drawer.close();
          await clRead(v);
        }catch(e){
          if([401,403,404].includes(e.status)){drawer.close();void clRead(v);}
          else fail(e.status===409?"配置已更新，未覆盖他人修改。本次输入已保留，请回读比较。":e.message||"处理未成功，请核对当前值。");
          apply.disabled=false;
        }
      };
    }
    if(conflicts.length) drawer.addEventListener("input",e=>{
      if(!e.target.closest(".cl-conflict")) drawer.dataset.edited="1";
    });
    drawer.addEventListener("close",()=>{
      drawer.remove();
      if(!document.getElementById("agent-observation-drawer")?.open&&clCurrent(v)){
        const target=opener.isConnected?opener:[...region.querySelectorAll("[data-cl-action]")].find(n=>n.dataset.clAction===action&&n.dataset.clId===id);
        target?.focus({preventScroll:true});
      }
    });
    drawer.addEventListener("click",e=>{
      const b=e.target.closest("[data-cl-action]");
      if(!b) return;
      if(b.dataset.clAction==="close") drawer.close();
      if(["add","remove"].includes(b.dataset.clAction)) drawer.dataset.edited="1";
      if(b.dataset.clAction==="add") drawer.querySelector("#cl-rules").insertAdjacentHTML("beforeend",addRule());
      if(b.dataset.clAction==="remove") b.closest("details").remove();
      if(b.dataset.clAction==="decision"&&observations&&clCurrent(v)){
        drawer.close();void openObservation(observations,b.dataset.clId,opener);
      }
    });
    drawer.querySelector("form").onsubmit=async e=>{
      e.preventDefault();
      if(!save||!clCurrent(v)) return;
      const submitter=drawer.querySelector("[type=submit]");
      submitter.disabled=true;
      try{
        await request(v.path,{expected_version:d.version,...save(new FormData(e.target))});
        drawer.close();
        if(!clCurrent(v)) return;
        if(action==="source") await loadKnowledgeView({force:true});
        await clRead(v);
      }catch(error){
        if([401,403,404].includes(error.status)){drawer.close();void clRead(v);}
        else drawer.querySelector('[role="alert"]').textContent=error.status===409?"配置已变化。请保留本次调整，刷新后比较。":error.message||"保存失败，请核对输入。";
        submitter.disabled=false;
      }
    };
    document.body.append(drawer);drawer.showModal();
  }
  region.addEventListener("click",e=>{
    const b=e.target.closest("[data-cl-action]"),v=checklist;
    if(!b||!v||!clCurrent(v)) return;
    const {clAction:a,clId:id}=b.dataset;
    if(a==="tab"||a==="clear"){
      if(a==="tab") v.tab=id;
      Object.assign(v,{page:0,q:"",activity:"",status:"",availability:"",allFields:false});
      void clRead(v);
    }else if(a==="page") v.page=Number(id);
    else if(a==="state"){v.status=id;v.page=0;}
    else if(a==="subset") Object.assign(v,{allFields:id==="all",page:0,activity:"",status:""});
    else if(a==="refresh"){void clRead(v);return;}
    else {if(v.data) clEditor(v,b,a,id);return;}
    clRender(v);
  });
  region.addEventListener("submit",e=>{
    if(e.target.id!=="cl-search") return;
    e.preventDefault();
    const fd=new FormData(e.target),v=checklist;
    v.q=fd.get("q");v.activity=fd.get("activity")||"";v.page=0;
    if(fd.has("mode")){v.status=fd.get("mode");v.availability=fd.get("availability");}
    clRender(v);
  });
  region.addEventListener("change",e=>{
    if(e.target.matches('#cl-panel select[name="case"]')){
      Object.assign(checklist,{caseId:e.target.value,allFields:false,page:0,q:"",activity:"",status:""});
      clRender(checklist);
    }
  });
  function knowledgeSourceDirectory(project=null) {
    if(!overview) return needIdentity();
    if(!workspaceId) return knowledgePanel("知识资产",empty("请选择一个获准的工作空间。"));
    const context=knowledgeContext();
    if(!context) return empty("当前范围不可查看。");
    const view=knowledgeView?.key===knowledgeKey(context)?knowledgeView:null;
    const state=view?.data;
    const filters=context.filters||{};
    const categories=projectRows(state?.categories);
    const filterCategory=filters.category_id?customKnowledgeCategoryKey(filters.category_id):filters.category;
    const filterChoices={"":"全部类别",...knowledgeCategoryChoices(categories,{includeInactive:true})};
    if(filters.category_id&&!Object.hasOwn(filterChoices,filterCategory)) filterChoices[filterCategory]="当前类别不可见";
    const toolbar='<form id="knowledge-source-search" class="knowledge-filters" role="search">'+
      '<div><label class="form-label" for="knowledge-source-query">搜索来源</label>'+
      '<input class="form-control" id="knowledge-source-query" name="q" type="search" maxlength="160" value="'+esc(filters.q||"")+'" placeholder="名称、地址或可提供项"></div>'+
      knowledgeSelect("knowledge-filter-category","来源类别",filterChoices,filterCategory,"category_choice")+
      knowledgeSelect("ks-filter-mode","获取方式",{"":"全部方式",...clModes},filters.mode,"mode")+
      knowledgeSelect("ks-filter-status","登记状态",{all:"全部状态",active:"已启用",pending:"待关联",disabled:"已停用"},filters.status||"all","status")+
      '<button class="btn btn-outline-secondary" type="submit">搜索</button></form>';
    const onScope=project?'<a class="btn btn-outline-secondary" href="'+esc(catalogUrl("assets").href)+'">知识资产</a>':"";
    const scopeName=project?.name||project?.id||(overview.workspaces||[]).find(item=>item.id===workspaceId)?.name||workspaceId;
    const inherited=row=>Boolean(project&&row.project_id==null);
    const rows=projectRows(state?.items).map(row=>[
      '<strong>'+esc(row.name)+'</strong><div class="text-secondary">'+esc(row.description||"")+'</div><code>'+esc(row.address)+'</code>',
      esc(row.category_name||knowledgeCategories[row.category]||row.category),
      esc(project?(inherited(row)?"继承自空间":"项目自有"):scopeName),
      row.source_type==="git"&&row.usage!=="output"?
        '<div class="ks-git-ref">'+esc(row.git_ref)+'</div>'+
        (row.git_verification?'<small>已核验提交</small><code class="ks-commit">'+esc(row.git_verification.commit)+'</code><small>'+esc(timestamp(row.git_verification.checked_at))+'</small>':
          '<small>尚未核验</small>')+
        (row.active?'<a href="'+esc(knowledgeRunnerUrl({project:context.scope.project_id}).href)+'">查看 Runner 同步</a>':"")+
        '<div class="ks-git-result" role="status"></div>':esc(row.source_version||"未提供可核验版本"),
      esc(clModes[row.mode]||row.source_type||"未提供")+'<div data-cl-offer="'+esc(row.id)+'"></div>',
      esc(({active:"已启用",pending:"待关联",disabled:"已停用"})[row.status]||(row.active?"已启用":"已停用")),
      row.observation?esc(({success:"成功",error:"失败",failed:"失败",active:"已同步",empty:"无结果",candidate:"已读取候选",applicable:"已读取适用值",ok:"正常",unavailable:"不可用"})[row.observation.status]||row.observation.status)+'<small>'+esc(timestamp(row.observation.at))+'</small>':"暂无观测",
      esc(timestamp(row.updated_at)||"—"),
      inherited(row)?(view?.inheritance?.can_manage?knowledgeAction("exclude","排除来源",row.id):""):
        state?.can_manage?(row.active===true?(row.source_type==="git"&&row.usage!=="output"?knowledgeAction("verify-git","核验版本",row.id):"")+
          knowledgeAction("edit","编辑",row.id)+knowledgeAction("disable","停用",row.id):""):""
    ]);
    const output=view?.problem?'<p role="alert">'+esc(view.problem)+'</p>'+knowledgeAction("retry","重新读取"):
      state?'<p role="status">共 '+esc(state.total??rows.length)+' 项</p>'+
        listing(["知识源","类别","归属","源版本","获取方式与可提供项","登记状态","最近观测","更新时间","操作"],rows,
          project?"当前项目没有可读的有效知识源。":"当前工作空间没有可读知识源。","知识源目录")+
        (state.next_after?knowledgeAction("more","加载更多"):""):'<p role="status">正在读取知识源…</p>';
    const configuration=project&&view?.inheritance?knowledgeInheritancePanel(view.inheritance):
      view?.inheritanceProblem?knowledgePanel("继承设置",'<p role="status">'+esc(view.inheritanceProblem)+'</p>'):"";
    const index=state?.external_index, sync=index?.status;
    const status=index?knowledgePanel("Hindsight · "+esc(index.project),
      '<p role="status">'+(sync?.ok?(sync?.counts?.memory?.pending||sync?.counts?.knowledge?.pending?'等待索引回读':'最近同步成功'):sync?'同步异常，保留本地检索':'等待首次同步')+
      (sync?.at?' · '+esc(new Date(sync.at*1000).toLocaleString()):'')+'</p>'+
      ['knowledge','memory'].map(k=>'<p>'+(k==='memory'?'记忆库':'知识库')+' <code>'+esc(index.prefix+'-'+k)+'</code> · 已回读文档 '+esc(sync?.counts?.[k]?.present??'—')+' / '+esc(sync?.counts?.[k]?.eligible??'—')+'</p>').join('')):'';
    return '<section id="cl-panel" class="card workbench-directory"></section><div id="cl-catalog" class="stack knowledge-view">'+status+knowledgePanel(project?"项目知识索引":"知识资产",
      '<div class="knowledge-toolbar"><strong>'+esc(scopeName)+'</strong><div class="cluster">'+onScope+
      (state?.can_manage?knowledgeAction("create",project?"登记项目来源":"登记知识源"):"")+'</div></div>'+toolbar+output)+
      (!project&&state?.can_manage_categories===true?knowledgeCategoryPanel(view,categories):"")+configuration+'</div>';
  }
  function knowledgeCategoryPanel(view,categories) {
    return knowledgePanel("自定义类别",'<details id="knowledge-category-management"'+(view.categoriesOpen?' open':'')+'>'+
      '<summary>管理类别</summary><div class="knowledge-category-content">'+knowledgeAction("category-create","新建类别")+
      listing(["类别名称","状态","操作"],categories.map(row=>[esc(row.name),row.active?"启用":"停用",row.active?
        knowledgeAction("category-edit","重命名",row.id)+knowledgeAction("category-disable","停用",row.id):""]),
      "当前工作空间没有自定义类别。","自定义类别清单")+'</div></details>');
  }
  function knowledgeInheritancePanel(model) {
    const excluded=projectRows(model.excluded);
    return knowledgePanel("继承设置",
      '<p>继承工作空间知识源 · <strong>'+esc(model.enabled===true?"已启用":"未启用")+'</strong></p>'+
      (model.can_manage?knowledgeAction("inherit",model.enabled===true?"关闭继承":"开启继承"):"")+
      '<h3 class="h6 mt-3">已排除来源</h3>'+
      listing(["来源","来源版本","操作"],excluded.map(row=>[esc(row.name),esc(row.source_version||"未提供可核验版本"),
        model.can_manage?knowledgeAction("restore","恢复继承",row.id):""]),"没有可见的排除项。","已排除来源"));
  }

  async function writeKnowledge(view,endpoint,payload) {
    if(!currentKnowledgeView(view)) throw new Error("当前范围已变化，请重新打开该操作。");
    try {
      const receipt=await request(endpoint,payload);
      if(currentKnowledgeView(view)){
        if(checklist) void clRead(checklist);
        await loadKnowledgeView({force:true});
        if(receipt?.reused) notice("已使用同一作用域中的既有知识源。");
      }
    }catch(error){
      if(error.status===409){
        if(currentKnowledgeView(view)) await loadKnowledgeView({force:true});
        if(endpoint===knowledgeCategoryRouter){
          if(error.message?.includes("同名")) throw new Error("该工作空间已有同名类别，请更换名称。");
          throw new Error("类别状态或版本已变化，请核对最新类别后再办理。");
        }
        throw new Error("版本已变化，本次输入已保留，未覆盖其他人的修改。请对照最新记录后重新办理。");
      }
      if([401,403,404].includes(error.status)){
        if(currentKnowledgeView(view)) await loadKnowledgeView({force:true});
        throw new Error("当前来源或范围不可办理。请核对项目、来源状态及现有授权。");
      }
      throw error;
    }
  }
  function knowledgeAddressType(value) {
    try {
      const url=new URL(value.trim());
      if(/\.git\/?$/i.test(url.pathname)) return "git";
      const parts=url.pathname.split("/").filter(Boolean);
      if(url.protocol==="https:"&&["github.com","gitlab.com","bitbucket.org"].includes(url.hostname)&&parts.length===2&&
        !["about","topics","explore","marketplace","help","users","orgs"].includes(parts[0])) return "git";
    } catch {}
    return "reference";
  }
  async function ksVerifyGit(view,row,control){
    if(control.disabled||!currentKnowledgeView(view)) return;
    const note=control.closest("tr").querySelector(".ks-git-result");
    const update=(text,failed=false)=>{
      note.setAttribute("role",failed?"alert":"status");
      note.textContent=text;
    };
    control.disabled=true;
    update("正在核验已登记的 Git 版本…");
    try{
      const result=await request(knowledgeRouter+"/verify-git",{...view.context.scope,id:row.id,expected_revision:row.index_revision});
      if(!currentKnowledgeView(view)) return;
      const latest=result?.item;
      if(latest?.id!==row.id||latest.git_verification?.git_ref!==row.git_ref||!latest.git_verification?.commit){
        update("尚无匹配当前版本的核验结果，请刷新目录。",true);return;
      }
      await loadKnowledgeView({force:true});
      if(knowledgeView?.key===view.key) notice("Git 提交已核验。Runner 同步和实际使用需分别查看回执。");
    }catch(error){
      if(!currentKnowledgeView(view)) return;
      if([401,403,404,409].includes(error.status)){
        await loadKnowledgeView({force:true});
        if(knowledgeView?.key===view.key) notice(error.status===409?"来源已变化，请核对最新版本后重新核验。":"当前无权核验或来源已不可用。");
      }else{
        update((error.status===503?"核验服务未配置或当前无法读取该引用。":"本次核验未完成，请稍后重试。")+
          (row.git_verification?"保留上次核验记录。":"请核对仓库地址和版本引用。"),true);
      }
    }finally{control.disabled=false;}
  }
  async function ksDisable(view,row,control){
    const payload={...view.context.scope,id:row.id,expected_revision:row.index_revision};
    control.disabled=true;
    try{
      const preview=await request(knowledgeRouter,{...payload,operation:"preview_disable"});
      if(!currentKnowledgeView(view)||dialog.open) return;
      const names=items=>(items||[]).map(x=>x.name||x).join("、")||"无";
      const impacts=(preview.priorities||[]).map(x=>(x.project||"工作空间")+" · "+x.item_id);
      platformDialog("停用知识源",'<section id="ks-impact"><h3 class="h5">'+esc(row.name)+'</h3>'+
        '<p>'+esc(preview.effect||"后续请求将不再采用此来源。")+'</p>'+
        terms([["授权关联项目",names(preview.projects)],["可提供项",names(preview.fields)],["优先映射",names(impacts)],
          ["依赖此来源",names(preview.dependents)],["共用访问能力的来源",names(preview.shared)]])+
        '<p>仅展示当前有权查看的关联。停用不会删除既有材料、修改冻结快照或停用共用连接。</p></section>',
        "","停用",()=>writeKnowledge(view,knowledgeRouter,{...payload,operation:"disable"}));
    }catch(error){if(currentKnowledgeView(view)) notice(error.status===409?"来源已更新，请刷新后重新预览。":"无法读取停用影响，请核对权限和当前来源。");}
    finally{control.disabled=false;}
  }
  function ksPick(caps,dictionary,onSelect){
    const picker=document.createElement("dialog");
    picker.id="ks-picker";picker.setAttribute("aria-labelledby","ks-caption");
    picker.innerHTML='<h2 class="h3" id="ks-caption">选择已有访问能力</h2><label for="ks-query">按名称、类型、范围或信息项搜索</label>'+
      '<input id="ks-query" type="search" class="form-control"><p role="status"></p><div class="ks-results"></div>'+
      '<button type="button" class="btn" id="ks-back">返回登记表</button>';
    const search=picker.querySelector("input"),list=picker.querySelector(".ks-results");
    const names=new Map(dictionary.map(f=>[f.id,f.name]));
    const render=()=>{
      const hits=caps.map((c,i)=>({i,pending:!!c.repository,blocked:c.selectable===false,reason:c.reason||"技能已声明，尚无对应的受管只读连接",name:c.name,kind:c.kind,scope:c.project||"工作空间",
        fields:(c.fields||[]).map(id=>id+" "+(names.get(id)||"")).join("、")||"尚未声明",
        actions:(c.actions||[]).map(a=>a==="read"?"读取":a).join("、")||"尚未声明"}))
        .filter(c=>[c.name,c.kind,c.scope,c.fields,c.actions].join(" ").toLowerCase().includes(search.value.trim().toLowerCase()));
      picker.querySelector("[role=status]").textContent="匹配 "+hits.length+" 项，可用 "+hits.filter(c=>!c.blocked).length+" 项";
      list.innerHTML=hits.map(c=>'<article><b>'+esc(c.name)+'</b><p>'+esc(c.kind+" · "+c.scope+" · "+c.actions)+
        '</p>'+(c.blocked?'<p class="text-secondary">'+esc(c.reason)+'</p>'+(c.pending?'<button type="button" class="btn btn-outline-primary" data-ks-pick="'+c.i+'">关联技能（待读取授权）</button>':'')+'</article>':'<p>可提供信息　'+esc(c.fields)+'</p><button type="button" class="btn btn-outline-primary" data-ks-pick="'+c.i+'">选择</button></article>')).join("")||empty("暂无匹配项。已有 Skill、MCP 和服务集成的受管只读连接自动列出，无需重复登记。");
    };
    search.oninput=render;
    picker.onclick=e=>{
      const pick=e.target.closest("[data-ks-pick]");
      if(pick){onSelect(caps[Number(pick.dataset.ksPick)]);picker.close();}
      else if(e.target.id==="ks-back") picker.close();
    };
    const close=()=>picker.close();
    dialog.addEventListener("close",close,{once:true});
    picker.onclose=()=>{dialog.removeEventListener("close",close);picker.remove();};
    document.body.append(picker);render();picker.showModal();search.focus();
  }
  async function knowledgeSourceEditor(view,row=null) {
    const v=checklist;
    if(!v||!clCurrent(v)) return;
    await clRead(v);
    if(!currentKnowledgeView(view)||!clCurrent(v)||dialog.open) return;
    const cfg=v.data;
    if(!cfg?.can_manage){notice("暂时无法读取来源配置，请核对权限或刷新后重试。");return;}
    const binding=cfg.sources.find(s=>s.source_id===row?.id);
    const offer=!row||row.usage!=="output"&&!!binding;
    const fields=binding?.fields||[];
    const initialMode=binding?.mode||row?.source_type||"reference";
    let selected=cfg.capabilities.find(c=>(c.selectable!==false||c.repository)&&c.kind===binding?.capability_kind&&c.reference===binding?.capability_ref);
    const field=(name,label,value,max,required=false)=>'<label class="form-label" for="knowledge-source-'+name+
      '">'+label+'</label><input class="form-control" id="knowledge-source-'+name+'" name="'+name+'" maxlength="'+max+
      '" value="'+esc(value||"")+'"'+(required?' required':"")+'>';
    const technical=row?.source_type||"reference";
    const category=row?.category_id?customKnowledgeCategoryKey(row.category_id):row?.category||"basis";
    const choices=knowledgeCategoryChoices(projectRows(view.data?.categories),{current:row});
    const form='<div class="knowledge-editor">'+
      '<div>'+field("name","知识源名称",row?.name,256,true)+'</div>'+
      '<div>'+field("address","知识源地址",row?.address,2048,true)+
      '<div class="knowledge-address-options"><span id="knowledge-address-type" role="status"></span>'+
      '<label class="form-check form-switch"><input id="knowledge-address-git" class="form-check-input" type="checkbox"'+
      (technical==="git"?' checked':"")+'><span class="form-check-label">按 Git 仓库处理</span></label></div>'+
      '<div id="knowledge-address-ref"'+(technical==="git"?"":" hidden")+'>'+
      field("git_ref","Git 版本引用",row?.git_ref,256,technical==="git")+
      '<p id="ks-git-identity" class="form-hint" role="status"></p>'+
      '<p class="form-hint">Git 同步无需另选访问能力。保存后可核验公开 GitHub 分支或使用受管连接。提交核验、Runner 同步与智能体实际使用分别记录。</p></div></div>'+
      knowledgeSelect("knowledge-edit-category","类别",choices,category,"category_choice")+
      '<div><label for="knowledge-source-description" class="form-label">知识源描述</label><textarea class="form-control" rows="3"'+
      ' id="knowledge-source-description" name="description" maxlength="4096">'+esc(row?.description||"")+'</textarea></div>'+
      (offer?knowledgeSelect("ks-mode","获取方式",clModes,initialMode)+
        '<div id="ks-cap"><strong>访问能力</strong><p id="ks-selected"></p><button type="button" class="btn btn-outline-primary" id="ks-cap-open">选择已有能力</button> '+
        '<button type="button" class="btn" id="ks-clear">取消关联</button></div>'+
        knowledgeSelect("ks-repo","依赖仓库",{"":"无",...Object.fromEntries(cfg.sources.filter(x=>x.mode==="git"&&x.source_id!==row?.id).map(x=>[x.source_id,x.name]))},String(binding?.repository_id||""))+
        '<fieldset><legend class="h4">可提供信息</legend><label for="ks-field-query">按名称或编号筛选</label><input type="text" class="form-control mb-2" id="ks-field-query">'+
        '<div id="ks-fields">'+cfg.dictionary.filter(x=>x.active!==false||fields.includes(x.id)).map(x=>'<label><input type="checkbox" value="'+esc(x.id)+'"'+
          (fields.includes(x.id)?" checked":"")+'> '+esc(x.id+" "+x.name)+'</label>').join("")+'</div></fieldset>'+
        '<p class="form-hint">只登记能力和信息项，实际读取时仍会核对权限、适用对象和版本。</p>':"")+'</div>';
    let explicit=Boolean(row);
    platformDialog(row?"编辑知识源":"登记知识源",row?terms([["索引修订",row.index_revision],...(technical==="git"?[]:[["源版本",row.source_version||"未提供可核验版本"]])]):"",
      form,"保存",async values=>{
        const source=Object.fromEntries([...values].map(([key,value])=>[key,String(value).trim()]));
        delete source["ks-mode"];delete source["ks-repo"];
        const categoryChoice=source.category_choice;
        delete source.category_choice;
        const customId=selectedKnowledgeCategoryId(categoryChoice);
        source.category=customId?(row?.category||"knowledge"):categoryChoice;
        if(customId!==(row?.category_id??null)) source.category_id=customId;
        source.source_type=git.checked?"git":"reference";
        let parsed;
        try { parsed=new URL(source.address); } catch {}
        if(!parsed||!["http:","https:","file:"].includes(parsed.protocol)||parsed.username||parsed.password||parsed.search||
          (parsed.protocol==="file:"&&parsed.hostname)||(git.checked&&(parsed.protocol==="http:"||parsed.hash))){
          address.setCustomValidity("请输入符合来源规则且不包含凭据的地址。");
          address.reportValidity();
          throw new Error(address.validationMessage);
        }
        if(git.checked&&(!source.git_ref?.startsWith("refs/")||source.git_ref.includes(".."))){
          ref.setCustomValidity("请填写以 refs/ 开头的 Git 版本引用。");
          ref.reportValidity();
          throw new Error(ref.validationMessage);
        }
        if(source.source_type!=="git") delete source.git_ref;
        const payload={...view.context.scope,operation:row?"update":"create",source};
        if(row) Object.assign(payload,{id:row.id,expected_revision:row.index_revision});
        if(offer){
          const repo=dialog.querySelector("#ks-repo").value;
          const ids=[...dialog.querySelectorAll("#ks-fields :checked")].map(x=>x.value);
          payload.declaration={expected_version:cfg.version,mode:mode.value,fields:ids,
            ...(mode.value!=="git"&&selected?{capability_kind:selected.kind,capability_ref:selected.reference}:{}),
            ...(mode.value==="reference"&&repo?{repository_id:Number(repo)}:{})};
        }
        await writeKnowledge(view,knowledgeRouter,payload);
      },{cancelLabel:"取消"});
    const address=dialog.querySelector("#knowledge-source-address");
    const git=dialog.querySelector("#knowledge-address-git");
    const ref=dialog.querySelector("#knowledge-source-git_ref");
    const status=dialog.querySelector("#knowledge-address-type");
    const mode=dialog.querySelector("#ks-mode");
    function showCap(){
      dialog.querySelector("#ks-selected").textContent=selected?[selected.name,selected.kind,selected.project||"工作空间",...(selected.selectable===false?["待读取授权，不会发起采集"]:[])].join(" · "):
        mode.value==="dynamic"?"复用当前范围内已有的只读连接，无需重复登记":"未关联 · 仅引用时不推定已读取正文";
      dialog.querySelector("#ks-clear").hidden=!selected;
      dialog.querySelector("#ks-cap").hidden=mode.value==="git";
      dialog.querySelector("#ks-repo").parentElement.hidden=mode.value!=="reference";
    }
    if(offer){
      mode.onchange=()=>{explicit=true;git.checked=mode.value==="git";refreshAddress();};
      dialog.querySelector("#ks-cap-open").onclick=()=>ksPick(cfg.capabilities,cfg.dictionary,c=>{selected=c;showCap();});
      dialog.querySelector("#ks-clear").onclick=()=>{selected=null;showCap();};
      dialog.querySelector("#ks-field-query").oninput=e=>{
        for(const label of dialog.querySelectorAll("#ks-fields label")) label.hidden=!label.textContent.toLowerCase().includes(e.target.value.toLowerCase().trim());
      };
    }
    function gitIdentity(){
      const changed=row&&(address.value.trim()!==row.address||ref.value.trim()!==row.git_ref);
      dialog.querySelector("#ks-git-identity").textContent=changed?"仓库地址或版本引用已变更，保存后需重新核验。":
        row?.git_verification?"当前已核验提交　"+row.git_verification.commit:"此版本尚未核验。";
    }
    function refreshAddress() {
      gitIdentity();
      if(!explicit) git.checked=knowledgeAddressType(address.value)==="git";
      ref.required=git.checked;
      ref.disabled=!git.checked;
      ref.parentElement.hidden=!git.checked;
      if(mode){
        if(git.checked) mode.value="git";
        else if(mode.value==="git") mode.value="reference";
        showCap();
      }
      status.textContent=git.checked?"Git 仓库":mode?.value==="dynamic"?"动态系统":"网页／文档引用";
    }
    git.addEventListener("change",()=>{explicit=true;address.setCustomValidity("");ref.setCustomValidity("");refreshAddress();});
    address.addEventListener("input",()=>{address.setCustomValidity("");refreshAddress();});
    ref.addEventListener("input",()=>{ref.setCustomValidity("");gitIdentity();});
    refreshAddress();
  }
  function knowledgeCategoryEditor(view,row=null) {
    platformDialog(row?"重命名类别":"新建类别","",
      '<div><label class="form-label" for="knowledge-category-name">类别名称</label>'+
      '<input class="form-control" id="knowledge-category-name" name="name" required value="'+esc(row?.name||"")+'"></div>',
      "保存",async values=>{
        const field=dialog.querySelector("#knowledge-category-name");
        const name=String(values.get("name")||"").trim();
        if(!name||[...name].length>128){field.focus();throw new Error("请输入 1 至 128 字的类别名称。");}
        await writeKnowledge(view,knowledgeCategoryRouter,{workspace_id:view.context.scope.workspace_id,
          operation:row?"update":"create",name,...(row?{id:row.id,expected_revision:row.index_revision}:{})});
      });
  }
  region.addEventListener("submit",event=>{
    if(event.target.id!=="knowledge-source-search") return;
    event.preventDefault();
    const url=new URL(location.href);
    url.searchParams.delete("ks_usage");
    const values=new FormData(event.target), query=String(values.get("q")||"").trim();
    const category=String(values.get("category_choice")||""), customId=selectedKnowledgeCategoryId(category);
    for(const key of ["ks_q","ks_category","ks_category_id","ks_mode","ks_status"]) url.searchParams.delete(key);
    if(query) url.searchParams.set("ks_q",query);
    if(values.get("mode")) url.searchParams.set("ks_mode",values.get("mode"));
    if(values.get("status")) url.searchParams.set("ks_status",values.get("status"));
    if(customId) url.searchParams.set("ks_category_id",customId);
    else if(category) url.searchParams.set("ks_category",category);
    if(url.href===location.href) void loadKnowledgeView({force:true});
    else location.assign(url.href);
  });
  region.addEventListener("toggle",event=>{
    if(event.target.id==="knowledge-category-management"&&knowledgeView) knowledgeView.categoriesOpen=event.target.open;
  },true);
  region.addEventListener("click",event=>{
    const control=event.target.closest("[data-knowledge-action]");
    if(!control) return;
    const view=knowledgeView;
    if(!view||!currentKnowledgeView(view)||view.loading) return;
    const operation=control.dataset.knowledgeAction;
    if(operation==="more"){void loadKnowledgeView({more:true});return;}
    if(operation==="retry"){void loadKnowledgeView({force:true});return;}
    const id=control.dataset.knowledgeId;
    const row=projectRows(view.data?.items).find(item=>String(item.id)===id);
    const config=view.inheritance;
    if(operation.startsWith("category-")&&view.context.mode==="workspace"&&view.data?.can_manage_categories===true){
      const item=projectRows(view.data.categories).find(category=>String(category.id)===id);
      if(operation==="category-create") knowledgeCategoryEditor(view);
      else if(item?.active&&operation==="category-edit") knowledgeCategoryEditor(view,item);
      else if(item?.active&&operation==="category-disable"){
        platformDialog("停用类别",'<p>'+esc(item.name)+' 将停止用于新登记。已有来源保留此类别。</p>',"","停用",
          ()=>writeKnowledge(view,knowledgeCategoryRouter,{workspace_id:view.context.scope.workspace_id,
            operation:"disable",id:item.id,expected_revision:item.index_revision}));
      }
    }else if(operation==="create"&&view.data?.can_manage===true) knowledgeSourceEditor(view);
    else if(operation==="verify-git"&&view.data?.can_manage===true&&row?.active&&row.source_type==="git"&&row.usage!=="output"&&
      (!view.context.scope.project_id||row.project_id===view.context.scope.project_id)) void ksVerifyGit(view,row,control);
    else if(operation==="edit"&&view.data?.can_manage===true&&row?.active===true) knowledgeSourceEditor(view,row);
    else if(operation==="disable"&&view.data?.can_manage===true&&row?.active===true){
      void ksDisable(view,row,control);
    } else if(config?.can_manage===true&&["inherit","exclude","restore"].includes(operation)){
      const excluded=projectRows(config.excluded).find(item=>String(item.id)===id);
      const inherited=row?.origin==="inherited"||Boolean(row&&row.project_id==null);
      if((operation==="exclude"&&!inherited)||(operation==="restore"&&!excluded)) return;
      const payload={operation:operation==="inherit"?"set":operation,expected_revision:config.index_revision};
      if(operation==="inherit") payload.enabled=config.enabled!==true;
      else payload.source_id=(operation==="exclude"?row:excluded).id;
      const endpoint="/v1/workbench/knowledge-inheritance?"+new URLSearchParams(view.context.scope);
      if(control.disabled) return;
      control.disabled=true;
      void writeKnowledge(view,endpoint,payload).catch(error=>notice(error.message)).finally(()=>{control.disabled=false;});
    }
  });

  function knowledgeRunnerDirectory() {
    const context=knowledgeContext();
    const view=context&&knowledgeView?.key===knowledgeKey(context)?knowledgeView:null;
    const data=view?.data;
    const runners=projectRows(view?.runners);
    const selected=runners.find(runner=>runner.runner_id===context?.runner);
    const back='<a class="btn btn-outline-secondary" href="'+esc(catalogUrl("execution-nodes",
      context?.scope.project_id?{execution_project:context.scope.project_id}:{}).href)+'">返回执行机</a>';
    const choose=listing(["Runner 实例","项目","操作"],runners.map(item=>[
      esc(item.node_name||item.runner_id)+'<div class="text-secondary">'+esc(item.runner_id)+'</div>',esc(item.project_id||"工作空间"),
      '<a class="btn btn-outline-secondary" href="'+esc(knowledgeRunnerUrl({project:item.project_id,node:item.node_id,runner:item.runner_id}).href)+
        '"'+(item.runner_id===context.runner?' aria-current="page"':"")+'>查看同步与装载</a>'
    ]),"当前范围没有可见 Runner 实例。","Runner 实例");
    const summary=knowledgePanel("Runner 仓库同步",'<div class="knowledge-toolbar">'+back+
      (selected?'<strong>'+esc(selected.node_name||selected.runner_id)+'</strong>':"")+'</div>'+
      (!view||view.loading&&!runners.length?'<p role="status">正在读取 Runner…</p>':choose)+
      (view?.problem?'<p role="alert">'+esc(view.problem)+'</p>'+knowledgeAction("retry","重新读取"):""));
    if(!context?.runner||!data) return '<div class="stack knowledge-view">'+summary+
      (context?.runner&&!view?.problem?'<p role="status">正在读取实例回执…</p>':"")+'</div>';
    const sync=listing(["知识源","仓库引用","最新获准提交","本次回报提交","本机启用提交","数据根","最近同步","处理结果"],
      projectRows(data.sync).map(row=>[
        esc(row.source_name||row.source_id||"未回报"),esc(row.repository_address||"未回报")
          +(row.git_ref?'<div class="text-secondary">'+esc(row.git_ref)+'</div>':""),
        esc(row.latest_authorized_commit||"未回报"),esc(row.reported_commit||"未回报"),
        esc(row.active_commit||"未回报"),esc(row.data_root||"未回报"),
        esc(row.recorded_at?timestamp(row.recorded_at):"未回报"),esc(({active:"已启用",failed:"同步失败",unreported:"未回报",authorization_inactive:"原版本已不在授权范围"})[row.status]||row.status||"未回报")+
          (row.error_code?'<div class="text-secondary">'+esc(row.error_code)+'</div>':"")
      ]),"当前实例没有可读的仓库同步回执。","仓库同步");
    const receiptStates={discovered:"仅发现",loaded:"已装载",used:"已使用"};
    const loaded=listing(["名称与类型","来源","版本与提交","内容摘要","路径","记录时间","Agent／任务尝试","回执状态"],
      projectRows(data.items).map(row=>[
        '<strong>'+esc(row.name||"未回报")+'</strong><div class="text-secondary">'+esc(row.kind||"未回报")+'</div>',
        esc(row.source_name||row.source_id||"未回报"),esc(row.version||(row.commit?"随仓库提交 "+row.commit:"未回报")),
        '<code>'+esc(row.digest||"未回报")+'</code>',
        '<div>本地 <code>'+esc(row.local_path||"未回报")+'</code></div>'+
          (row.relative_path?'<div>仓库 <code>'+esc(row.relative_path)+'</code></div>':""),
        esc(row.recorded_at?timestamp(row.recorded_at):"未回报")+
          (row.observed_at?'<div class="text-secondary">发现 '+esc(timestamp(row.observed_at))+'</div>':""),
        esc([row.agent_id,row.task_id?"任务 #"+row.task_id:null,row.attempt_id?"尝试 #"+row.attempt_id:null].filter(Boolean).join(" · ")||"未回报"),
        '<span class="badge">'+esc(receiptStates[row.state]||"未回报")+'</span>'+
          (row.evidence_ref?'<div>证据引用 <code>'+esc(row.evidence_ref)+'</code></div>':"")
      ]),"当前实例没有可读的装载回执。","知识与技能装载明细");
    return '<div class="stack knowledge-view">'+summary+knowledgePanel("仓库同步状态",sync)+
      knowledgePanel("知识与技能装载明细",loaded+(data.next_after?knowledgeAction("more","加载更多回执"):""))+'</div>';
  }

  function projectDetails() {
    if (!overview) return needIdentity();
    const project = selectedProject();
    const back='<a class="btn btn-outline-secondary" href="'+esc(projectListUrl().href)+'">返回测试项目</a>';
    if (!project) return panel("项目",empty(engineeringMode?"当前身份没有可见项目。":"该项目在当前空间不可查看。")+
      (engineeringMode?"":'<div class="mt-3">'+back+'</div>'));
    const chrome=engineeringMode?"":projectDetailChrome(project);
    if(knowledgeProjectRoute()) return chrome+knowledgeSourceDirectory(project);
    if(projectNodesRoute()) return chrome+projectNodesDirectory(project);
    const matches = task => task.project_id === project.id && (task.workspace_id || null) === (project.workspace_id || null);
    const tasks = projectView?.tasks?.tasks || overview.tasks.filter(matches);
    const sameTask = currentRow() && (!project.workspace_id && active.task.task.project_id === project.id);
    const group = sameTask ? active.demand_delivery : null;
    const plan = sameTask ? active.plan : null;
    const items = group?.items || plan?.items || [];
    const chooser = engineeringMode ? overview.projects.map(item =>
      btn(item.name || item.id,"platform_project",selectKey(item),item === project)).join(" ") : "";
    const report = projectView?.report;
    const refs = report?.references || [];
    const canWrite = project.workspace_id && workspaceAllows("report.write", project.workspace_id,project.id,"project",project.id);
    const reportActions = canWrite ? '<div class="cluster">' +
      btn(report ? "新建报告版本" : "建立迭代报告","platform_project_report","") +
      (report ? btn("引用已归档任务","platform_project_reference","") : "") + '</div>' : "";
    const pagination=projectView?.tasks?.next_after ? btn("加载更多项目任务","platform_project_more",projectView.tasks.next_after) : "";
    const projectTaskList=(engineeringMode?taskGroups(tasks):taskTable(tasks,"项目任务",true))+pagination;
    const assetDuties=!engineeringMode&&overview?.membership_authority==="members"
      ?btn("跨空间资产采用","platform_project_asset_duties",JSON.stringify([project.workspace_id,project.id])):"";
    const actions=chooser||assetDuties?'<div class="workbench-project-actions cluster">'+chooser+assetDuties+'</div>':"";
    const description=engineeringMode?"":'<dl class="project-description"><dt>项目描述</dt><dd>'+
      (project.description?esc(project.description):'<span class="text-secondary">未登记项目描述</span>')+'</dd></dl>';
    return chrome+'<div class="workbench-project-detail stack">'+panel(engineeringMode?"项目":"项目信息",description+actions+terms([["工作空间",project.workspace_id],["交付类型",label(project.type)],
      ["策略版本",project.policy_version],["目标构建",report?.target_build],["报告版本",report?.version]])) +
      (engineeringMode?"":projectTaskList)+
      grid(panel("当前交付阻塞",listing(["工作项","阻塞"],(group?.blockers || []).map(item =>
        [esc(item.item_key),esc(tr(item.code))]),plan?.clarification_state === "open" ? plan.question : "当前选中任务没有已登记的交付阻塞。")),
      panel("报告引用",listing(["原任务","原构建","目标比对","快照"],refs.map(ref =>
        [rowLink(ref.source_task_id),esc(ref.source_build),esc(ref.build_comparison === "distinct_build" ?
          "不同构建，目标构建需另行验证" : label(ref.build_comparison)),
          ref.source_kind === "review" ? btn("查看原报告","platform_direct_report",ref.source_snapshot_id) : esc(ref.source_snapshot_id)]),
        "没有可见的历史报告引用。") + reportActions)) +
      panel("迭代映射",listing(["外部项目","外部迭代","映射类型"],(projectView?.links || []).map(link =>
        [esc(link.external_project_id),esc(link.external_iteration_id),esc(label(link.link_kind))]),"没有可见的排期或交付映射。") +
        (projectView?.problems || []).map(empty).join("")) +
      panel("必需交付清单",listing(["工作项","状态","任务"],items.map(item => [
        esc(item.objective || item.item_key),esc(tr(item.state || item.wait_reason)),
        (item.current_task_id || item.worker_task_id) ? rowLink(item.current_task_id || item.worker_task_id) : "—"
      ]),"打开项目内的需求任务可查看其交付清单。")) + (engineeringMode?projectTaskList:"")+'</div>';
  }

  function engineeringAssets() {
    if(!overview) return needIdentity();
    const projectDefault = selectedProject()?.id || "";
    const lookup = '<form id="platform-catalog"><label class="platform-label" for="catalog-project">资产目录项目</label>' +
      '<input id="catalog-project" name="project" required value="' + esc(assetCatalog?.project || projectDefault) +
      '"><label class="platform-label space-top" for="catalog-token">项目资产凭据</label>' +
      '<input id="catalog-token" name="token" type="password" autocomplete="off" ' + (!catalogToken ? "required" : "") +
      '><div class="space-top"><button type="submit">读取资产目录</button></div></form>';
    const catalog = assetCatalog?.revisions || [];
    const publications = (overview.publications || []).map(item => {
      const p = item.publication;
      const canWithdraw = workspaceAllows("asset_version.withdraw",item.workspace_id,p.owner_project_id,"asset_version",p.revision_id);
      return [esc(item.asset_id + " · " + item.version),esc(p.target_project_id || item.workspace_id),
        esc(p.target_build),status(item.state),
        canWithdraw && item.state !== "withdrawn" ? btn("撤回版本","platform_withdraw",p.id) : ""];
    });
    const catalogListing=lookup+listing(["资产与版本","适用范围","状态","操作"],catalog.map(item => [
        esc(item.asset_id + " · " + item.version),esc(item.applicable_scope),status(item.state),
        [item.selectable ? btn("登记选版","platform_select",item.id) : "",
          item.source_project_id !== assetCatalog.project && item.state === "validated" ?
            btn("登记适用性","platform_verify_asset",item.id) : ""].join(" ")
      ]),assetCatalog?"所选目录暂无可见资产版本。":"选择项目并读取后查看目录。");
    return '<div class="stack minimals-asset-view">'+
      panelAccent("发布、预览与撤回",listing(["资产与版本","发布范围","适用构建","状态","操作"],
      publications,"暂无当前身份获准读取的发布记录。")) +
      panel("项目资产目录",catalogListing) +
      panel("撤回后的执行规则",terms([["新派发与装载","按资产可用性检查，撤回版本不得新选"],
        ["已装载尝试","按已冻结清单与执行权处理"],["历史记录","按原证据权限查询"]]))+'</div>';
  }

  function members() {
    if (!overview) return needIdentity();
    return panelAccent("当前身份",terms([["主体",overview.actor],["项目职责",label(overview.role)],
      ["可见项目",overview.projects.map(p => p.id).join("、") || null]])) +
      panel("当前主体的授权",listing(["空间","项目","动作","对象","授予时间"],overview.permissions.map(item =>
        [esc(item.workspace_id),esc(item.project_id),esc(item.action),esc(item.object_kind + " / " + item.object_id),
         esc(timestamp(item.granted_at))]),"该身份没有独立的工作空间对象授权记录。")) +
      panel("获准查看的项目成员",listing(["主体","类型","项目","动作","对象"],(overview.members || []).map(item =>
        [esc(item.principal_id),esc(item.kind),esc(item.project_id),esc(item.action),esc(item.object_kind + " / " + item.object_id)]),
        "暂无可见的项目成员授权。"));
  }

  function mcp() {
    if (!overview) return needIdentity();
    const roleMode=overview.role_authority==="roles";
    const tabs = [["active",roleMode?"我的授权":"有效委托"],["history","授权历史"],["confirmations","申请与待确认"]];
    const controls = '<nav class="cluster workbench-mcp-segments" aria-label="委托记录视图">' +
      tabs.map(([key,title])=>btn(title,"platform_mcp_tab",key,mcpTab===key)).join("")+'</nav>';
    const manage=roleMode&&accountIdentity?.administrator?btn("客户端管理","platform_mcp_clients"):"";
    const actions=roleMode?'<div class="cluster">'+btn("新建授权","platform_mcp_create","",true)+manage+'</div>':"";
    const toolbar='<div class="workbench-mcp-toolbar">'+controls+actions+'</div>';
    if (mcpTab === "confirmations") return toolbar+
      (roleMode?panel("客户端授权申请",btn("查看待确认申请","platform_mcp_applications")):"")+
      panel("委托下的确认记录",listing(["请求","任务","动作","业务版本","状态","操作"],
      (overview.confirmations || []).map(item => [esc(item.id),rowLink(item.task_id),esc(item.action),esc(item.business_version),
        status(item.status),item.status === "pending" && overview.permissions.some(grant =>
          grant.action === item.action + ".confirm" && grant.object_kind === "task" &&
          grant.workspace_id === item.workspace_id && grant.project_id === item.project_id &&
          [String(item.task_id),"*"].includes(grant.object_id)) ?
          btn("打开确认","platform_confirm",item.id) : ""]), "暂无当前主体可见的确认记录。"));
    const running=new Set(["active","pending_connection"]);
    const grants = overview.grants.filter(grant => mcpTab === "active" ? running.has(grant.status) : !running.has(grant.status));
    const filters=roleMode?'<div class="record-filters mb-3"><div><label class="form-label" for="mcp-filter-client">客户端名称</label>'+
      '<input id="mcp-filter-client" class="form-control" type="search"></div>'+
      scopeSelect("mcp_filter_scope","委托范围",[["","全部范围"],...[...new Set(grants.map(g=>accessScope(g.workspace_id,g.project_id)))].map(v=>[v,v])],"")+
      scopeSelect("mcp_filter_status","委托状态",[["","全部状态"],...[...new Set(grants.map(g=>g.status))].map(v=>[v,label(v)])],"")+'</div>':"";
    const rows=listing(["客户端","资源范围","动作","到期时间","状态","操作"],
      grants.map(grant => [esc(grant.client_name||grant.client_id),esc(accessScope(grant.workspace_id,grant.project_id)),
        esc(grant.actions.join("、")),esc(timestamp(grant.expires_at)),status(grant.status),
        roleMode?btn("详情","platform_mcp_details",grant.id):(running.has(grant.status) ? [
          grant.actions.includes("task.read") && grant.actions.some(action => !["task.read","task.list"].includes(action)) ?
            btn("缩减为仅查询","platform_restrict",grant.id) : "",
          btn("撤销此委托","platform_revoke",grant.id)
        ].join(" ") : esc(timestamp(grant.revoked_at)))
      ]),"暂无此类委托。","MCP 委托");
    return toolbar+panel(mcpTab==="active"?(roleMode?"我的授权":"有效委托"):"授权历史",filters+
      '<div id="mcp-filter-results"'+(roleMode?' class="mcp-delegation-table"':'')+'>'+rows+
      '</div><p id="mcp-filter-empty" class="text-secondary" role="status" hidden>没有匹配的委托。</p>');
  }

  function alertTimeline(events) {
    return '<ul class="timeline">'+[...events].sort((a,b)=>b.created_at-a.created_at).map(item=>
      '<li class="timeline-event"><div class="timeline-event-icon bg-warning-lt" aria-hidden="true"></div>'+
      '<div class="timeline-event-card"><div class="text-secondary small">'+esc(timestamp(item.created_at))+
      '</div><strong>'+esc(item.kind)+'</strong><p>'+esc(item.detail)+'</p></div></li>').join("")+'</ul>';
  }


  let executionNodeState=null;
  const executionNodeDrafts=new Map();
  const executionDraftKey=state=>JSON.stringify([state.actor,state.workspace,state.project]);
  const executionNodeRoute=() => !engineeringMode && route()==="execution-nodes";
  const executionRoles={"test-leader":"测试负责人","test-worker":"测试执行","test-auditor":"审查","test-asset":"测试资产","test-repeator":"周期重测"};
  const executionCapabilities={script:"脚本",browser:"浏览器",codex:"Codex"};
  const executionStates={awaiting_registration:"待登记",pending_validation:"待验证",validation_failed:"验证失败",
    validation_running:"验证中",validating:"验证中",active:"已启用",revoked:"已撤销",expired:"已过期"};
  function executionNodeScope() {
    return workspaceId && accountIdentity?.principal_id ? workspaceId : null;
  }
  function executionNodeStateCurrent(state) {
    return executionNodeRoute() && isSignedIn() && state===executionNodeState &&
      state.workspace===executionNodeScope() && state.actor===accountIdentity?.principal_id;
  }
  function executionNodeFileLink(value) {
    if(typeof value!=="string"||!value.startsWith("/")||value.startsWith("//")) return null;
    const url=new URL(value,location.origin);
    return url.origin===location.origin?url.href:null;
  }
  async function loadExecutionNodes(selectedProject) {
    if(knowledgeRunnerRoute()) return loadKnowledgeView();
    const workspace=executionNodeScope();
    if(!executionNodeRoute()||!workspace||!isSignedIn()) return;
    const prior=executionNodeState;
    const sameScope=prior?.workspace===workspace&&prior?.actor===accountIdentity.principal_id;
    const deepProject=new URLSearchParams(location.search).get("execution_project")||"";
    const project=selectedProject??(sameScope?prior.project:deepProject);
    const focused=document.activeElement?.id;
    const state={workspace,project,actor:accountIdentity.principal_id,busy:true,
      receipt:sameScope&&project===prior.project?prior.receipt:null};
    executionNodeState=state;
    display();
    try {
      const scope=new URLSearchParams({workspace_id:workspace});
      if(project) scope.set("project_id",project);
      const endpoint="/v1/workbench/execution-node-release?"+scope;
      const [result,release]=await Promise.all([
        request("/v1/workbench/execution-nodes?"+scope),
        (project||accountIdentity.superadministrator===true)?request(endpoint).catch(()=>null):null,
      ]);
      if(!executionNodeStateCurrent(state)) return;
      if(!Array.isArray(result.nodes)||typeof result.can_manage!=="boolean") throw new Error("执行机接口回执无效");
      state.nodes=result.nodes;
      state.canManage=result.can_manage;
      state.release=release;
      state.catalogUrl=endpoint;
      state.downloadUrl="/v1/workbench/execution-node-release/download?"+scope;
      if(!state.canManage){
        state.receipt=null;
        executionNodeDrafts.delete(executionDraftKey(state));
      }
    } catch (error) {
      if(executionNodeStateCurrent(state)){
        state.nodes=null;
        if(sameScope&&prior.nodes&&![401,403,404].includes(error.status)){
          state.nodes=prior.nodes;state.problem="刷新失败，数据已过期。请核对上次回报时间。";return;
        }
        state.canManage=false;
        state.receipt=null;
        if([401,403,404].includes(error.status)) executionNodeDrafts.delete(executionDraftKey(state));
        state.problem="无法读取执行机，请核对当前工作空间权限并重试。";
      }
    } finally {
      if(executionNodeStateCurrent(state)) {
        state.busy=false;
        display();
        const focusNode=new URLSearchParams(location.search).get("focus_node");
        if(focusNode&&!dialog.open&&!prior?.nodes) [...document.querySelectorAll('[data-execution-action="details"]')].find(b=>b.dataset.nodeId===focusNode)?.click();
        if(!dialog.open&&focused?.startsWith("execution-node-")) document.getElementById(focused)?.focus({preventScroll:true});
      }
    }
  }
  function executionNodeValidation(row) {
    const rounds=Array.isArray(row.validation?.rounds)?row.validation.rounds:[];
    const outcomes={passed:"通过",failed:"失败",expired:"已过期",revoked:"已撤销",
      pending:"待回报",running:"验证中",observed:"已观察",unknown:"待核实"};
    const result=value=>outcomes[value]||value||"未回报";
    const failureReasons={process_unavailable:"进程无法访问",process_mismatch:"监督进程不匹配",
      probe_unavailable:"验证探针不可用",exit_unavailable:"缺少进程退出证据"};
    const componentReport=value=>{
      if(value?.kind==="runner_result"&&value.checks) {
        return Object.entries(value.checks).map(([key,passed])=>(executionCapabilities[key]||key)+" "+(passed===true?"通过":"失败")).join("、");
      }
      if(value?.kind==="inspector_exit") return value.exit_code===0?"已核对正常退出":"异常退出 "+value.exit_code;
      if(value?.kind==="failure") return "失败 · "+(failureReasons[value.reason]||value.reason||"原因未返回");
      return result(typeof value==="string"?value:value?.outcome??value?.state);
    };
    if(!rounds.length) return esc(row.validation_generation??"—");
    const details=rounds.map(round=>'<li class="mb-2"><strong>第 '+esc(round.generation)+' 轮</strong> · '+esc(result(round.outcome))+
      '<div>Runner '+esc(componentReport(round.runner))+' · Inspector '+esc(componentReport(round.inspector))+'</div>'+
      '<div class="text-secondary">'+esc(timestamp(round.started_at)||"—")+' 至 '+esc(timestamp(round.finished_at??round.expires_at)||"—")+'</div>'+
      (round.inspector_attached_at?'<div>监督绑定 '+esc(timestamp(round.inspector_attached_at))+'</div>':"")+'</li>').join("");
    return '<details><summary>验证记录（'+esc(rounds.length)+'）</summary><ul class="list-unstyled mt-2">'+details+'</ul></details>';
  }
  const executionNodeName=row=>row.node_name||"未命名执行机";
  const executionNodeTrigger=(kind,row)=>"execution-node-"+kind+"-"+row.node_id;
  function executionNodeActions(row) {
    const actions=[];
    if(row.state==="awaiting_registration") actions.push(["reissue","重新发码"]);
    if(["pending_validation","validating","validation_failed"].includes(row.state))
      actions.push(["start_validation",row.state==="pending_validation"?"开始验证":"重试验证"]);
    if(!["revoked","expired"].includes(row.state)) actions.push(["revoke","撤销节点"]);
    if(row.registered_at&&row.state!=="revoked"){
      for(const [component,name] of [["runner","Runner"],["inspector","Inspector"]]){
        actions.push(["rotate_component","换证 "+name,component],["revoke_component","撤销 "+name,component]);
      }
    }
    return actions;
  }
  function executionNodeButton(row,action,title,component="",id="") {
    return '<button type="button" class="btn btn-sm btn-outline-secondary" data-execution-action="'+action+'" data-node-id="'+
      esc(row.node_id)+'" data-component="'+component+'"'+(id?' id="'+esc(id)+'"':"")+'>'+esc(title)+'</button>';
  }
  function executionNodeStatus(row) {
    return row.state==="active"&&row.production_claims_enabled!==true?"验证通过 · 正式领取未接通":executionStates[row.state]||row.state||"—";
  }
  const executionNodeCard=(title,content)=>panel(title,content).replace('class="card"','class="card workbench-directory execution-node-card"');
  function executionNodeDirectory() {
    const workspace=executionNodeScope();
    const state=executionNodeState;
    if(!workspace) return executionNodeCard("执行机",empty("请选择一个获准的工作空间。"));
    if(knowledgeRunnerRoute()) return knowledgeRunnerDirectory();
    if(!state||!executionNodeStateCurrent(state)||state.busy) return executionNodeCard("执行机",'<p role="status">正在读取执行机…</p>');
    if(state.problem&&!state.nodes) return executionNodeCard("执行机",'<p role="alert">'+esc(state.problem)+'</p>'+
      '<button class="btn btn-outline-secondary" id="execution-node-refresh" data-execution-action="refresh">重试</button>');
    const release=state.release;
    const packageUrl=executionNodeFileLink(state.downloadUrl);
    const catalogUrl=executionNodeFileLink(state.catalogUrl);
    const hasPackage=!!(packageUrl&&catalogUrl&&/^[0-9a-f]{64}$/i.test(release?.sha256??"")&&
      /^specus-[a-z0-9._-]+[.]zip$/i.test(release.package??"")&&release.manifest?.os==="windows"&&release.manifest.architecture==="x64");
    const projects=(overview?.projects??[]).filter(project=>project.workspace_id===workspace&&!project.catalog_project&&project.id);
    const projectNames=new Map(projects.map(project=>[project.id,project.name||project.id]));
    const projectSelect='<div><label class="form-label" for="execution-node-scope">筛选与验证项目</label>'+
      '<select class="form-select" id="execution-node-scope">'+
      '<option value="">全部可读项目</option>'+
      projects.map(project=>'<option value="'+esc(project.id)+'"'+(project.id===state.project?' selected':'')+'>'+
        esc(project.name||project.id)+'</option>').join("")+'</select></div>';
    const download=hasPackage?'<div class="execution-node-package">'+
      '<span>Windows x64 · '+esc(release.manifest.version)+'</span>'+
      '<a class="btn btn-primary" href="'+esc(packageUrl)+'" download="'+esc(release.package)+'">下载安装 ZIP</a>'+
      '<a class="btn btn-outline-secondary" href="'+esc(catalogUrl)+'" download>发行清单</a></div>'+
      '<details class="execution-node-install"><summary>安装说明与完整性校验</summary>'+
      terms([["文件大小",release.sizeBytes],["ZIP SHA-256",release.sha256],
      ["运行方式",release.manifest.supportedModes?.join("、")],["安装要求",release.manifest.prerequisites?.join("、")],
      ["完整性校验","SHA-256"]])+
      '<p class="text-secondary">保留原 ZIP 和发行清单，解包后运行 Install-ExecutionNode.ps1。登记、验证后，原 115.2 节点使用 -Action Install 并指定原 InstallRoot，待在途工作结束后重启。使用安装结果中的两条命令，在两个 PowerShell 7 窗口先运行 Start-Inspector.ps1，再运行 Start-Runner.ps1。</p></details>'
      :empty(state.project?"当前项目暂无可读的核准发行包。":accountIdentity?.superadministrator?
        "当前暂无可读的核准发行包。":"选择项目后可查看核准发行包。");
    const filter=new URLSearchParams(location.search);
    const dropdown=(key,label,values)=>'<label>'+label+' <select class="form-select" data-team-filter="'+key+'">'+["",...values].map(v=>'<option value="'+v+'"'+(v===filter.get(key)?" selected":"")+'>'+(v||"全部")+'</option>').join("")+'</select></label>';
    const rows=state.nodes.filter(row=>["runner","state"].every(k=>!filter.get("node_"+k)||teamState(row)[k]===filter.get("node_"+k))).map(row=>{
      const status=teamState(row), active=teamLinks(row,true);
      const actions=state.canManage&&executionNodeActions(row).length?executionNodeButton(row,"actions","操作","",executionNodeTrigger("actions",row)):"";
      return [executionNodeButton(row,"details",executionNodeName(row),"",executionNodeTrigger("details",row))+
          '<div class="form-hint">'+(row.state==="revoked"?"已撤销":row.registration_scope==="workspace"?"空间共享":"存量节点")+' · 优先级 '+esc(row.priority??"—")+'</div>', 
         '<div>Runner · '+esc(status.runner)+'</div><div>Inspector · '+esc(status.inspector)+'</div><div class="form-hint">最后回报<br>'+esc(status.at?timestamp(status.at):"暂无回报")+'</div>',
        '<strong class="'+(status.state==="占用待核对"?"node-pending":"")+'">'+esc(status.state)+'</strong>',
        esc((row.occupied??"—")+" / "+(row.capacity??"—")),active||"—",actions];
    });
    const draft=executionNodeDrafts.get(executionDraftKey(state))||{name:"",capabilities:[]};
    const roleField=(values,name,legend,selected)=>'<fieldset><legend class="form-label">'+legend+'</legend>'+
      Object.entries(values).map(([key,label])=>'<label class="form-check form-check-inline">'+
        '<input type="checkbox" class="form-check-input" name="'+name+'" value="'+key+'"'+
        (key==="script"?' checked disabled':selected.includes(key)?' checked':'')+'><span class="form-check-label">'+label+'</span></label>').join("")+'</fieldset>';
    const issue=state.canManage&&hasPackage&&state.project?executionNodeCard("接入执行机",
      '<form id="execution-node-issue" class="stack"><div><label class="form-label" for="execution-node-name">节点名称</label>'+
      '<input class="form-control" id="execution-node-name" name="node_name" maxlength="120" value="'+esc(draft.name)+'" required></div>'+
      '<div class="cluster"><span>登记范围 · 当前工作空间（项目仅用于接入验证）</span>'+
      '<label>优先级<input class="form-control" type="number" name="priority" min="-1000000" max="1000000" required value="'+esc(draft.priority??0)+'"></label>'+
      '<label>最大并发数<input class="form-control" type="number" name="capacity" min="1" max="2" required value="'+esc(draft.capacity??1)+'"></label></div>'+
      '<p class="form-hint">验证项目不限制执行范围。工作空间内合规项目及直属任务共享容量。最多 2 个并发。</p>'+
      roleField(executionCapabilities,"capability","能力",draft.capabilities)+
      '<div><button class="btn btn-primary" type="submit">确认授权并生成登记码</button></div></form>'):"";
    const result=state.receipt?executionNodeCard("一次性登记码",
      '<p class="mb-1"><code>'+esc(state.receipt.code)+'</code></p>'+
      '<p class="text-secondary">有效至 '+esc(timestamp(state.receipt.expiresAt))+'。在目标机登记时输入此码。</p>'+
      '<button type="button" class="btn btn-outline-secondary" data-execution-action="dismiss">隐藏登记码</button>'):"";
    return '<div class="execution-node-directory">'+executionNodeCard("项目与接入",
      '<div class="execution-node-tools">'+projectSelect+
      '<a class="btn btn-outline-secondary" href="'+esc(knowledgeRunnerUrl({project:state.project}).href)+'">Runner 仓库同步</a>'+
      '<details class="node-download"><summary class="btn btn-outline-secondary">下载与安装</summary><div class="node-package-content">'+download+'</div></details></div>'+
      (!state.project?'<p class="text-secondary mb-0">选择用于接入验证的项目。新执行机归属当前工作空间。</p>':""))+
      (state.problem?'<p class="alert alert-danger" role="alert">'+esc(state.problem)+'</p>':"")+
      executionNodeCard("执行机列表",'<div class="cluster mb-3"><a class="btn btn-outline-secondary" href="#operations">返回运行监督</a>'+
        '<button class="btn btn-outline-secondary" id="execution-node-refresh" type="button" data-execution-action="refresh">刷新</button>'+dropdown("node_runner","连接",["在线","离线","未知"])+dropdown("node_state","执行状态",["执行中","规划已承接","占用待核对","已领取·待启动","等待协作","空闲","状态未知"])+'</div>'+
        listing(["执行机","连接与监督","执行状态","占用/容量","关联任务","操作"],rows,state.nodes.length?"没有符合筛选条件的执行机。":state.project?"当前项目没有执行机。":"当前工作空间没有执行机。","执行机列表").replace('<table ','<table data-node-overview '))
        .replace('<h2 class="card-title">','<h2 class="card-title" id="execution-node-list-heading" tabindex="-1">')+
      result+issue+'</div>';
  }
  async function mutateExecutionNodes(state,payload,fromDialog=false) {
    if(!executionNodeStateCurrent(state)||!state.canManage||state.submitting) {
      if(fromDialog) throw new Error("当前项目或节点状态已变化，请重新打开操作。");
      return;
    }
    state.submitting=true;
    state.problem=null;
    try {
      const result=await request("/v1/workbench/execution-nodes",payload);
      if(!executionNodeStateCurrent(state)) return;
      if(payload.action==="issue") executionNodeDrafts.delete(executionDraftKey(state));
      if((payload.action==="issue"||payload.action==="reissue") &&
          typeof result.registration_code==="string"&&Number.isSafeInteger(result.expires_at)) {
        state.receipt={code:result.registration_code,expiresAt:result.expires_at};
      }
      await loadExecutionNodes();
    } catch {
      const message="操作未完成。请刷新核对节点状态、授权和当前版本，再决定是否重试。";
      if(fromDialog) throw new Error(message);
      if(executionNodeStateCurrent(state)) {
        state.problem=message;
        display();
      }
    } finally {state.submitting=false;}
  }
  function teamState(row){
    const t=row.team, at=Math.max(t?.planner_at||0,t?.worker_at||0), online=!!at&&t.at-at<30;
    const running=t?.attempts?.some(a=>a.state==="running");
    const planning=t?.leases?.some(l=>l.held&&l.accepted&&!l.result&&!l.exit&&l.expires_at>t.at);
    const state=!online||!t.inspector_ready?"状态未知":running?"执行中":planning?"规划已承接":t.leases?.some(l=>l.held&&!l.exit&&(l.result||!l.expires_at||l.expires_at<=t.at))||t.attempts?.some(a=>a.state==="stop_pending")?"占用待核对":row.occupied?"已领取·待启动":t.responsibilities?"等待协作":"空闲";
    return {runner:online?"在线":at?"离线":"未知",inspector:t?.inspector_ready?"就绪":"未就绪",state,at:Math.max(at,t?.inspector_at||0)};
  }
  function teamLinks(row,only){
    const t=row.team;
    if(!t?.tasks)return "";
    return t.tasks.map(a=>{
      const active=t.attempts?.some(v=>v.task===a.id&&["claimed","loaded","running","stop_pending"].includes(v.state))||t.leases?.some(v=>v.task===a.id&&v.held)||t.owners?.includes(a.id);
      if(only&&!active)return "";
      const url="?workspace="+encodeURIComponent(row.workspace_id)+(a.project?"&project="+encodeURIComponent(a.project):"")+"&task="+a.id;
      if(only){
        const full=(a.name||"任务")+" · "+a.uuid;
        const summary=(a.name||"").split(/目标版本[：:]|测试范围[：:]/)[0].trim().replace(/^请测试\s*/,"")||"测试任务";
        return '<div class="node-related"><a class="node-subject" href="'+esc(url)+'#task" title="'+esc(full)+'" aria-label="'+esc(full)+'">'+esc(summary)+'</a><span class="node-full">'+esc(full)+'</span><a href="'+esc(url)+'#project-workbench">智能体视图</a></div>';
      }
      return '<p><a href="'+esc(url)+'#task">'+esc(a.name)+" · "+esc(a.uuid)+'</a> · '+esc(a.project||"空间直属")+(a.parent?" · 父任务 #"+a.parent:"")+' <a href="'+esc(url)+'#project-workbench">智能体视图</a></p>';
    }).join("");
  }
  setInterval(()=>{
    if(!executionNodeRoute()||document.hidden||!executionNodeState?.nodes||executionNodeState.busy||document.querySelector("dialog[open]")||document.activeElement?.closest("#execution-node-issue,[data-node-overview]")||document.querySelector(".node-download[open]"))return;
    void loadExecutionNodes(executionNodeState.project);
  },15000);
  function teamPreview(row,state) {
    const t=row.team;
    const time=v=>v?timestamp(v):"暂无回报";
    const guide='<h3 class="h6 mt-3">本地启动</h3><p>请在目标机查看安装结果中的完整路径。以登记账号打开两个 PowerShell 7 窗口，先运行安装目录下的 bin/Start-Inspector.ps1，监督就绪后运行 bin/Start-Runner.ps1。仅重启缺失的组件。凭证失效请核对节点授权与轮换状态。</p>';
    if(!t) return guide;
    const mgr=t.manager, labels={running:"运行中",stopped:"已停止",manual:"原手动进程",failed:"启动失败",draining:"等待在途结束",backoff:"退避重试",stop:"停止",start:"启动",restart:"重启",recover:"恢复",cancelled:"已取消"};
    const controls='<h3 class="h6">组件管理</h3>'+(mgr?.online?["Inspector","Runner"].map(k=>{
      const v=mgr[k];
      return '<div class="mb-2">'+k+' · '+esc(labels[v.actual])+' · 指令 '+esc(labels[v.operation])+' · 代次 '+v.applied+'/'+v.generation+'<br>'+
        (state.canManage?["start","stop","restart","recover"].map(op=>'<button type="button" class="btn btn-outline-secondary me-1" data-comp="'+k+'" data-op="'+op+'" '+(v.applied!==v.generation||v.actual==="manual"?"disabled":"")+'>'+labels[op]+'</button>').join(""):"")+'</div>';
    }).join("")+'<p>停止或重启会等待在途工作结束。启动可恢复符合条件的委派。点击重新核对查看结果。</p>':'<p>本机管理进程未连接。新版安装后可在节点登记账号下运行 bin/Manage-Node.ps1，手动进程保持原状。</p>');
    return guide+controls+teamLinks(row,false)+terms([["执行状态",teamState(row).state],["监督",t.inspector_ready?"已就绪":"未就绪，请核对 Inspector"],["监督最近回报",time(t.inspector_at)],
      ["规划心跳",time(t.planner_at)],["执行轮询",time(t.worker_at)]])+
      '<h3 class="h6 mt-3">上线影响预览</h3>'+terms([["核对时间",time(t.at)],["Leader 负责主任务",t.owners.map(id=>"#"+id).join("、")||"暂无"],
      ["原任务可续办",t.resume+" 项"],["新主任务当前可接",t.new_limit+" 项"],["Worker 空余槽",t.worker_free],["本团队待执行 / 待审核",t.team_workers+" / "+t.team_audits],["审核角色",t.auditor?"与执行共享容量，独立审核":"当前包或授权不支持"],["空间直属", "按实际授权核实"]])+
      '<p>按现有心跳和项目范围估算。离线或未就绪时需在连接后重新核对，实际领取受其他执行机竞争影响。</p>'+
      '<h3 class="h6 mt-3">运行与对账</h3>'+t.leases.map(l=>'<p>'+esc("任务 #"+l.task+" · 委派 #"+l.work+" · 第 "+l.generation+" 代 · "+time(l.start)+" · "+(l.result?"计划已收 "+time(l.result)+"，Worker 委派 "+l.issued:"未见计划结果")+" · "+(l.exit?"正常退出已核对 "+time(l.exit):l.held?(l.expires_at>t.at&&!l.result?(l.accepted?"规划已承接，等待计划结果":"已领取，待启动"):"占用待核对，退出待核实"):"未占用"))+'</p>').join("")+
      t.attempts.map(a=>'<p>'+esc(a.role+" · 任务 #"+a.task+" · 尝试 #"+a.id+" · 第 "+a.generation+" 代 · "+a.state+" "+(a.outcome||""))+'</p>').join("")+
      '<p>已收计划但缺退出证据时，恢复原 Inspector 自动补报。核对不会重派或强制释放。</p><button class="btn btn-outline-secondary" type="button" id="team-recheck">重新核对</button>';
  }
  function handleExecutionNodeAction(event) {
    const target=event.target.closest("[data-execution-action]");
    if(!target||!executionNodeRoute()) return;
    const action=target.dataset.executionAction;
    if(action==="refresh") {void loadExecutionNodes();return;}
    const state=executionNodeState;
    if(!state||!executionNodeStateCurrent(state)) return;
    if(action==="jump"){
      const heading=document.getElementById("execution-node-list-heading");
      heading?.scrollIntoView({block:"start"});
      heading?.focus({preventScroll:true});
      return;
    }
    if(action==="dismiss") {state.receipt=null;display();return;}
    const row=state.nodes?.find(item=>String(item.node_id)===target.dataset.nodeId);
    if(!row) return;
    if(action==="details"){
      dialogContent("执行机详情 · "+executionNodeName(row),'<div class="execution-node-identity">'+terms([
        ["节点 ID",row.node_id],["所属工作空间",row.workspace_id],["验证项目",row.project_id],["最大并发数",row.capacity],["已占用",row.occupied],["状态",executionNodeStatus(row)],
        ["Runner ID",row.runner_id],["Runner 状态",row.runner_status],
        ["Inspector ID",row.inspector_id],["Inspector 状态",row.inspector_status],
        ["登记时间",row.registered_at?timestamp(row.registered_at):null],["启用时间",row.enabled_at?timestamp(row.enabled_at):null]
      ])+teamPreview(row,state)+'<h3 class="h6 mt-3">验证</h3>'+executionNodeValidation(row)+'</div><div class="form-footer">'+
      (row.runner_id?'<a class="btn btn-outline-secondary" href="'+esc(knowledgeRunnerUrl({project:row.project_id,node:row.node_id,runner:row.runner_id}).href)+'">Runner 同步与装载</a>':"")+
      close()+'</div>');
      document.querySelectorAll("dialog[open] [data-comp]").forEach(btn=>btn.onclick=async()=>{
        const component=btn.dataset.comp;
        btn.disabled=true;
        try{
          await request("/v1/workbench/execution-nodes",{action:"component_action",node_id:row.node_id,component,operation:btn.dataset.op,expected_generation:row.team.manager[component].generation,request_id:crypto.randomUUID()});
          document.getElementById("team-recheck")?.click();
        }catch{btn.textContent="状态可能已变化，请重新核对";}
      });
      document.getElementById("team-recheck")?.addEventListener("click",async()=>{
        document.getElementById("team-recheck")?.closest("dialog")?.close();
        await loadExecutionNodes(state.project);
        [...document.querySelectorAll('[data-execution-action="details"]')].find(b=>b.dataset.nodeId===row.node_id)?.click();
      });
      return;
    }
    if(!state.canManage||!Number.isSafeInteger(row.version)) return;
    const available=executionNodeActions(row);
    if(action==="actions"){
      dialogContent("执行机操作 · "+executionNodeName(row),
        '<div class="execution-node-dialog-actions">'+available.map(([id,title,component])=>
          executionNodeButton(row,id,title,component)).join("")+'</div><div class="form-footer">'+close()+'</div>');
      return;
    }
    const selected=available.find(([id,,component])=>id===action&&(component||"")===target.dataset.component);
    if(!selected) return;
    const payload={action,node_id:row.node_id,expected_version:row.version};
    const component=selected[2];
    if(component) payload.component=component;
    const impacts={
      revoke:"撤销此节点的接入授权。节点不能再领取新任务。",
      revoke_component:component==="runner"?"撤销 Runner 凭证后，该节点停止新领取；在途执行按现有租约和对账处理。":
        "撤销 Inspector 凭证后，依赖该监督授权的任务暂停派发，直到监督恢复。",
      rotate_component:"替换所选组件凭证，另一组件凭证保持原状。此节点需要重新验证。"
    };
    if(!impacts[action]) {if(dialog.open) dialog.close();void mutateExecutionNodes(state,payload);return;}
    const fields=action==="rotate_component"?
      '<label class="form-label" for="execution-node-replacement">替换 SHA-256</label>'+
      '<input class="form-control" id="execution-node-replacement" name="replacement" autocomplete="off" maxlength="128" required'+
      ' aria-describedby="execution-node-digest-help"><p class="text-secondary" id="execution-node-digest-help">输入目标机 StageRotation 显示的 64 位十六进制摘要。</p>':"";
    dialogContent(selected[1],'<div class="execution-node-identity">'+terms([["执行机",executionNodeName(row)],["节点 ID",row.node_id],
      ["组件",component==="runner"?"Runner":component==="inspector"?"Inspector":null]])+'</div>'+
      '<p>'+esc(impacts[action])+'</p>'+inputForm(fields,action==="rotate_component"?"确认换证":"确认撤销").replace(">关闭<",">取消<"),
      {platform:true,operation:async form=>{
        if(action==="rotate_component"){
          const digest=String(form.get("replacement")||"").trim().toLowerCase();
          if(!/^[0-9a-f]{64}$/.test(digest)) throw new Error("替换 SHA-256 必须为 64 位十六进制。");
          payload.replacement_sha256=digest;
        }
        await mutateExecutionNodes(state,payload,true);
      }});
    if(fields) document.getElementById("execution-node-replacement")?.focus();
    else dialog.querySelector('[data-action="dialog_close"]')?.focus();
  }
  region.addEventListener("click",handleExecutionNodeAction);
  dialog.addEventListener("click",handleExecutionNodeAction);
  function rememberExecutionNodeDraft(event) {
    const form=event.target.form;
    const state=executionNodeState;
    if(form?.id!=="execution-node-issue"||!state?.canManage||!executionNodeStateCurrent(state)) return;
    const data=new FormData(form);
    executionNodeDrafts.set(executionDraftKey(state),{name:data.get("node_name"),priority:data.get("priority"),capacity:data.get("capacity"),capabilities:data.getAll("capability")});
  }
  region.addEventListener("input",rememberExecutionNodeDraft);
  region.addEventListener("change",event=>{
    if(event.target.dataset.teamFilter){
      const url=new URL(location.href);
      url.searchParams.set(event.target.dataset.teamFilter,event.target.value);
      history.replaceState(history.state,"",url);display();return;
    }
    if(event.target.id==="execution-node-scope") void loadExecutionNodes(event.target.value);
    else rememberExecutionNodeDraft(event);
  });
  region.addEventListener("submit",event=>{
    if(event.target.id!=="execution-node-issue") return;
    event.preventDefault();
    const state=executionNodeState;
    if(!state?.canManage||!executionNodeStateCurrent(state)) return;
    const form=new FormData(event.target);

    void mutateExecutionNodes(state,{action:"issue",node_name:form.get("node_name").trim(),registration_scope:"workspace",priority:Number(form.get("priority")),capacity:Number(form.get("capacity")),
      workspace_id:state.workspace,project_id:state.project,
      capabilities:["script",...form.getAll("capability")],package_sha256:state.release.sha256});
  });


  function operations() {
    if (!engineeringMode) return topologyView()?executionTopology():scopedRecordsView();
    const row = currentRow();
    if (!row) return needTask();
    const control = row.control;
    const attempt = control.attempt;
    const controls = active.actor.can_control && attempt ? '<div class="cluster">' +
      btn("请求暂停","pause",row.task.id,false,control.state !== "running") +
      btn("受权接管","take_over",row.task.id,false,control.state !== "stopped") +
      btn("交还并恢复","hand_back",row.task.id,false,control.state !== "manual" || control.recovery_blockers.length > 0) + '</div>' : "";
    return panel("选择任务或工作项",taskRows().map(item => btn("任务 #" + item.task.id,"platform_ops_task",item.task.id,item === row)).join(" ")) +
      grid(panelAccent("协调端 · Inspector",terms([["执行控制",label(control.state)],["控制版本",control.version],
        ["Runner",attempt?.runner_id],["独立停跑回执",row.stop_receipt?.observation],["Inspector",row.stop_receipt?.inspector_id]]) + controls),
      panel("运行保护",terms([["租约截止",timestamp(attempt?.lease_expires_at)],["执行代次",attempt?.generation],
        ["检查点摘要",attempt?.checkpoint_digest],["恢复阻塞",control.recovery_blockers.map(tr).join("、") || null]]))) +
      panel("执行节点与尝试",listing(["节点","尝试","代次","状态"],row.attempts.map(item =>
        [esc(item.runner_id),esc(item.id),esc(item.generation),status(item.status)]),"尚无节点尝试记录。")) +
      panel("协调端告警",row.inspector_alerts.length ? alertTimeline(row.inspector_alerts) : empty("当前任务没有已记录的软告警。"));
  }

  function delivery() {
    if (!engineeringMode) return scopedRecordsView();
    const row = currentRow();
    if (!row) return needTask();
    return grid(panelAccent("当前任务入口",terms([["任务",active.source.task_id],["渠道",label(active.source.channel)],
      ["外部受理标识",active.source.external_id],["当前澄清版本",active.plan?.question ? active.plan.version : null],
      ["澄清答复人",active.plan?.clarification?.resolver_id]]) + rowLink(active.source.task_id)),
      panel("MCP",'<a href="#mcp">查看当前主体的委托</a>')) + deliveryView(row);
  }

  const recordsSource=()=>route()==="operations"?"operations":"integration";
  const isRecordRoute=()=>["operations","delivery"].includes(route());
  const topologyView=()=>!engineeringMode && location.hash==="#operations/topology";
  const topologyScopeSelected=()=>Boolean(workspaceId &&
    (!recordQuery.workspace_id || recordQuery.workspace_id===workspaceId));
  const recordFilterKeys=["workspace_id","project_id","status","task_id","since","until"];
  function recordFiltersFromUrl(params) {
    return Object.fromEntries(recordFilterKeys.map(key=>[key,params.get("filter_"+key)]).filter(([,value])=>value));
  }
  const recordFormContext = () => JSON.stringify([route(),workspaceId,
    recordFiltersFromUrl(new URLSearchParams(location.search))]);
  const recordPageContext = () => JSON.stringify([location.search,route(),workspaceId,accountIdentity?.principal_id]);
  function persistedRecordFilters(url) {
    for (const key of recordFilterKeys) {
      url.searchParams.delete("filter_"+key);
      if (recordQuery[key]) url.searchParams.set("filter_"+key,recordQuery[key]);
    }
  }
  function focusRecord(key) {
    const rows=region.querySelectorAll('[data-action="platform_record_open"]');
    const match=[...rows].find(row=>row.dataset.value===key);
    (match||$("#record-detail-start"))?.focus({preventScroll:true});
  }
  function operationsReturn() {
    const encoded=new URLSearchParams(location.search).get("operations_origin");
    if (!encoded || !encoded.startsWith("/")) return null;
    try {
      const origin=new URL(encoded,location.origin);
      if(origin.origin===location.origin && origin.pathname===location.pathname && origin.hash==="#operations") return origin;
    } catch {}
    return null;
  }
  function recordTaskLink(record) {
    const params={workspace:record.workspace_id,task:record.task_id};
    if (record.attempt_id) params.attempt=record.attempt_id;
    const origin=topologyView()?operationsRecordUrl(record):new URL(location.href);
    origin.searchParams.set("return_focus",record.key);
    origin.searchParams.set("return_scroll",String(Math.round(window.scrollY)));
    origin.searchParams.set("return_rows",String(recordView?.records.length || 0));
    persistedRecordFilters(origin);
    params.operations_origin=origin.pathname+origin.search+origin.hash;
    return '<a class="btn btn-outline-primary" href="'+esc(catalogUrl("task",params).href)+'">打开关联任务</a>';
  }

  async function loadRecords(offset=0) {
    if (engineeringMode || !isRecordRoute()) return;
    const surface=recordsSource(), ticket=++recordGeneration, context=recordPageContext();
    const isCurrent=()=>ticket===recordGeneration && isRecordRoute() && recordPageContext()===context;
    const params=new URLSearchParams(location.search);
    recordQuery=recordFiltersFromUrl(params);
    if (topologyView() && !topologyScopeSelected()) {
      recordView=null;
      recordDetail=null;
      display();
      return;
    }
    const key=params.get("record");
    const workspace=recordQuery.workspace_id || workspaceId || params.get("record_workspace") ||
      (overview?.platform_views?.includes(surface==="operations"?"operations.read":"integration.read") ? "*" : "");
    if (!workspace) {display();return;}
    const path="/v1/workbench/records/"+surface;
    const query=new URLSearchParams({...recordQuery,workspace_id:workspace,offset});
    if (workspace==="*" && query.get("project_id")) {
      const [projectWorkspace,projectId]=JSON.parse(query.get("project_id"));
      query.set("project_workspace",projectWorkspace);
      query.set("project_id",projectId);
    }
    for (const name of ["since","until"]) if (query.has(name)) {
      const at=Math.floor(new Date(query.get(name)).valueOf()/1000);
      if (Number.isFinite(at)) query.set(name,at);
      else query.delete(name);
    }
    const listRequest=async()=>{
      try{return await request(path+"?"+query);}
      catch(error){
        if(!isCurrent())return;
        if(!topologyView())throw error;
        recordView=null;
        recordDetail=null;
        recordProblem=[403,404].includes(error.status)?"当前账号无权查看该空间或项目的执行拓扑。":"运行记录读取失败。";
        recordResultContext=context;
        display();
      }
    };
    const cards=await listRequest();
    if (!cards || !isCurrent()) return;
    const previousRows=Math.min(1000,Number(params.get(topologyView()?"topology_rows":"return_rows"))||0);
    const restoreKey=params.get("return_focus");
    while (!offset && cards.next_offset && cards.records.length<previousRows &&
      (topologyView() || !restoreKey || !cards.records.some(row=>row.key===restoreKey))) {
      query.set("offset",cards.next_offset);
      const page=await listRequest();
      if (!page || !isCurrent()) return;
      cards.records.push(...page.records);
      cards.next_offset=page.next_offset;
    }
    if (offset && recordView && recordResultContext===context) cards.records=[...recordView.records,...cards.records];
    let detail=null, problem="";
    if (key && !topologyView()) {
      try {detail=await request(path+"?"+new URLSearchParams({workspace_id:params.get("record_workspace")||workspace,record:key}));}
      catch (error) { problem=[403,404].includes(error.status)?"这条记录已不可见。":error.message; }
    }
    if (isCurrent()) {
      recordView=cards;
      recordDetail=detail;
      recordProblem=problem;
      recordResultContext=context;
      display();
      if (!topologyView() && (params.has("return_focus") || params.has("return_rows"))) {
        const y=Number(params.get("return_scroll"));
        if (Number.isFinite(y) && y>=0) window.scrollTo(0,y);
        if (restoreKey) focusRecord(restoreKey);
        const restored=new URL(location.href);
        restored.searchParams.delete("return_focus");
        restored.searchParams.delete("return_scroll");
        restored.searchParams.delete("return_rows");
        history.replaceState(history.state,"",restored);
        recordResultContext=recordPageContext();
      }
      return true;
    }
  }
  const recordOption=(id,name,value)=>'<option value="'+esc(id)+'"'+(value===id?' selected':'')+'>'+esc(name)+'</option>';
  function recordProjectOptions(workspace,value) {
    const action=recordsSource()==="operations"?"operations.read":"integration.read";
    return recordOption("","全部项目",value)+(overview?.record_projects||[])
      .filter(item=>item.action===action && (workspace==="*" || item.workspace_id===workspace))
      .map(item=>workspace==="*" ?
        recordOption(selectKey(item),item.workspace_name+" / "+item.name,value):
        recordOption(item.id,item.name,value)).join("");
  }
  function operationsRecordUrl(record) {
    const url=new URL(location.href);
    url.hash="operations";
    url.searchParams.delete("topology_rows");
    if(record){
      url.searchParams.set("record",record.key);
      url.searchParams.set("record_workspace",record.workspace_id);
    }
    if(url.searchParams.has("record"))url.searchParams.set("return_focus",url.searchParams.get("record"));
    if(recordView)url.searchParams.set("return_rows",String(recordView.records.length));
    return url;
  }
  function topologyUrl() {
    const url=new URL(location.href);
    url.hash="operations/topology";
    if(recordView)url.searchParams.set("topology_rows",String(recordView.records.length));
    return esc(url.href);
  }
  function executionTopology() {
    const back='<a class="btn btn-outline-secondary" href="'+esc(operationsRecordUrl().href)+'">返回执行记录</a>';
    if(!topologyScopeSelected())return panel("授权范围",empty("请从当前空间的执行记录打开拓扑。")+back);
    const current=recordResultContext===recordPageContext();
    if(current && !recordView && recordProblem){
      return panel("运行记录",empty(recordProblem)+back+
        (recordProblem==="运行记录读取失败。"?btn("重试","platform_record_more",0):""));
    }
    if(!current || !recordView)return panel("运行记录",'<p role="status">正在读取授权范围内的运行记录…</p>'+back);
    const records=recordView.records.filter(row=>row.workspace_id===workspaceId);
    const groups=new Map();
    for(const row of records){
      if(!row.attempt_id || row.generation==null)continue;
      const key=JSON.stringify([row.workspace_id,row.project_id,row.task_id,row.attempt_id,row.generation]);
      if(!groups.has(key))groups.set(key,{attempt:null,observations:new Map(),gap:null});
      const group=groups.get(key);
      if(row.kind==="attempt" && row.source)group.attempt=row;
      if(row.kind==="observation_gap")group.gap=row;
      if(row.kind==="inspector" && row.source && row.observed_at &&
        ["progress","business_wait","no_progress","failure"].includes(row.status)){
        const prior=group.observations.get(row.source);
        if(!prior || row.observed_at>prior.observed_at)group.observations.set(row.source,row);
      }
    }
    const rows=[];
    const viewRecord=(record,label)=>'<a class="btn btn-outline-secondary" href="'+
      esc(operationsRecordUrl(record).href)+'">'+esc(label)+'</a>';
    for(const group of groups.values()){
      const observations=[...group.observations.values()];
      const source=group.attempt||observations[0]||group.gap;
      if(!source)continue;
      rows.push([
        esc("#"+source.task_id+" · #"+source.attempt_id+" / "+source.generation),
        group.attempt?esc(group.attempt.source)+" · "+esc(label(group.attempt.status)):"—",
        observations.length?observations.map(record=>'<div class="workbench-topology-observation"><strong>'+esc(record.source)+'</strong> · '+
          esc(label(record.status))+'<small>观测 '+esc(timestamp(record.observed_at))+' · 记录 '+esc(timestamp(record.recorded_at??record.at))+
          '</small>'+viewRecord(record,"查看观测记录")+'</div>').join(""):
          esc(group.gap?"观测不足 · "+observationGapCause(group.gap.detail):"观测不足"),
        group.attempt&&observations.length?"共同关联尝试":"—",
        viewRecord(source,"回查来源")+(source.task_readable===true?recordTaskLink(source):""),
      ]);
    }
    const scope=overview?.workspaces?.find(space=>space.id===workspaceId);
    const dates=records.map(row=>row.at).filter(Number.isFinite);
    const timeWindow=dates.length?' · '+timestamp(Math.min(...dates))+" 至 "+timestamp(Math.max(...dates)):"";
    const windowNote='<p class="workbench-scope-note">基于当前已加载的运行记录 · '+esc(scope?.name||workspaceId)+
      ' / '+esc(recordQuery.project_id||"全部获准项目")+' · '+records.length+' 条记录'+esc(timeWindow)+'</p>';
    return '<div class="minimals-topology">'+panel("执行记录关系",windowNote+'<p class="text-secondary">节点在线状态未确认。</p>'+
      listing(["任务 · 尝试 / 代次","Runner","Inspector 观测","证据关系","回查"],rows,
        records.length?"当前记录尚无可核对的执行或观测来源。":"当前范围暂无运行记录。","执行拓扑关系")+
      '<div class="cluster mt-3">'+back+'</div>')+'</div>';
  }
  function scopedRecordsView() {
    const operations=recordsSource()==="operations";
    const scope=overview?.workspaces?.find(item=>item.id===workspaceId);
    const all=overview?.platform_views?.includes(operations?"operations.read":"integration.read");
    const problem=recordProblem?'<div class="alert alert-warning" role="status">'+esc(recordProblem)+'</div>':"";
    if (!scope && !all) return problem+panel("授权范围",empty("当前没有可查询的工作空间。"));
    const option=recordOption;
    const filterField=(name,title,control)=>'<div class="record-filter-field"><label class="form-label" for="record-'+name+
      '">'+title+'</label>'+control('id="record-'+name+'" name="'+name+'"')+'</div>';
    const filterInput=(name,title,type)=>filterField(name,title,attributes=>'<input class="form-control" '+attributes+
      ' type="'+type+'" value="'+esc(recordQuery[name] || "")+'"'+(name==="task_id"?' min="1" step="1" placeholder="例如 15"':"")+'>');
    const recordSelect=(name,title,options)=>filterField(name,title,attributes=>'<select class="form-select" '+attributes+
      '>'+options+'</select>');
    const current=recordResultContext===recordPageContext();
    const filterScope=esc(recordFormContext());
    const queryButton='<div class="cluster"><button class="btn btn-primary" type="submit"'+
      (recordFilterPending?' disabled aria-busy="true"':'')+'>'+(recordFilterPending?"查询中…":"查询记录")+'</button></div>';
    const endTime=filterInput("until","结束时间","datetime-local");
    const endAndQuery=operations?'<div class="record-filter-query-group">'+endTime+queryButton+'</div>':endTime+queryButton;
    const search='<form id="records-filter" class="record-filters" data-scope="'+filterScope+'">'+
      recordSelect("workspace_id","范围",(scope?option(workspaceId,scope.name,recordQuery.workspace_id):"")+
        (all?option("*","全部获准空间",recordQuery.workspace_id):""))+
      recordSelect("project_id","项目",recordProjectOptions(recordQuery.workspace_id || workspaceId || "*",recordQuery.project_id))+
      recordSelect("status","状态",option("","全部状态",recordQuery.status)+
      (operations?["received","ready","claimed","loaded","running","blocked","stop_pending","stopped","submitted","no_progress","observation_insufficient","repeated_failure","business_wait","failure","receipt","timeout","rejected","wrong_generation","late","unknown"]:
        ["received","running","submitted","blocked","pending","dispatching","unknown","delivered","failed"]).map(state=>option(state,label(state),recordQuery.status)).join(""))+
      filterInput("task_id","任务编号","number")+filterInput("since","开始时间","datetime-local")+endAndQuery+'</form>';
    const title=operations?"运行监督记录":"受理与外发记录";
    const tableBody=current && recordView ? '<div class="records-table'+(operations?' operations-record-table':'')+'">'+listing(["类型","工作空间 / 项目","任务","状态","节点 / 渠道","时间","操作"],
      recordView.records.map(item=>[esc(recordKind(item.kind)),esc(item.workspace_id+" / "+(item.project_id || "直属")),
        esc("#"+item.task_id),operations && item.control ? status(item.status)+
          '<div class="small text-secondary">'+esc(operationControlOutcome(item.control))+'</div>' : status(item.status),
        esc(operations?(item.node_id||item.source):item.source),esc(timestamp(item.recorded_at??item.at)),
        btn("查看记录","platform_record_open",item.key)]),
      "当前范围没有符合筛选条件的记录。",title)+'</div>' :
      empty("正在读取授权范围内的记录。");
    const moreRecords=current&&recordView?.next_offset?btn("加载更多记录","platform_record_more",recordView.next_offset):"";
    let detail="";
    if (current && recordDetail) {
      const row=recordDetail;
      const values=[["任务","#"+row.task_id],["工作空间",row.workspace_id],["项目",row.project_id||"直属"],
        ["状态",label(row.status)],["记录时间",timestamp(row.recorded_at??row.at)],["来源",row.node_id||row.source]];
      if (operations) {
        values.push(["观测时间",row.observed_at?timestamp(row.observed_at):"未取得"],
          ["最后一次有效观测",row.last_valid_observed_at?timestamp(row.last_valid_observed_at):"观测不足"],
          ["执行尝试",row.attempt_id?"#"+row.attempt_id:null],["执行代次",row.generation],
          ["原因",row.kind==="observation_gap"?observationGapCause(row.detail):row.detail]);
      } else {
        values.push(["详情",row.detail],["回执或外部标识",row.reference]);
      }
      const ableToReadTask=row.task_readable ?? workspaceAllows("task.read",row.workspace_id,row.project_id,"task",row.task_id);
      detail='<section class="workbench-record-detail">'+panel(recordKind(row.kind)+" · "+row.key,
        '<div id="record-detail-start" tabindex="-1">'+terms(values)+(operations&&row.control?controlReceiptView(row.control):"")+'</div>'+
        '<div class="cluster">'+(operations?(ableToReadTask?recordTaskLink(row):""):rowLink(row.task_id,"打开关联任务"))+
        (row.kind==="delivery" && row.status==="failed" && workspaceAllows("delivery.retry",row.workspace_id,row.project_id,"task",row.task_id)
          ?btn("补发原投递","platform_record_retry",row.key):"")+
        (operations&&row.workspace_id===workspaceId&&topologyScopeSelected()?
          '<a class="btn btn-outline-primary" href="'+topologyUrl()+'">执行拓扑</a>':"")+
        btn("返回记录列表","platform_record_back",row.key)+'</div>')+'</section>';
    }
    const topologyEntry=operations&&scope&&topologyScopeSelected()?
      '<div class="cluster mt-3"><a class="btn btn-outline-primary" href="'+topologyUrl()+'">查看执行拓扑</a></div>':"";
    if (operations) {
      const nodesEntry=workspaceId?'<a class="btn btn-outline-primary" href="#execution-nodes">执行机</a>':"";
      const directory='<div class="workbench-design-table">'+panel(title,
        '<div class="workbench-record-toolbar">'+search+topologyEntry+nodesEntry+'</div>'+(current?problem:"")+tableBody+moreRecords)+'</div>';
      return '<div class="workbench-record-directory stack">'+
        (detail?'<div class="operations-review-layout">'+directory+detail+'</div>':directory)+'</div>';
    }
    return '<div class="workbench-record-directory stack">'+detail+
      directoryCard("delivery",title,search+(current?problem:""),tableBody,moreRecords)+'</div>';
  }
  function operationControlOutcome(control) {
    if (control.applied) return ({takeover_committed:"人工接管已生效",handback_committed:"交还已生效",exit_confirmed:"进程退出已确认"})[control.phase]||
      (control.exit_confirmed_at?"进程退出已确认":"服务端已确认生效");
    if (control.outcome==="pending") return control.phase==="node_received"?"节点已收悉，停跑待确认":"请求已登记，停跑待确认";
    return ({wrong_generation:"回执代次不匹配",timeout:"等候回执超时",rejected:"未接受回执",
      late:"晚到回执",unknown:"回执结果未知",superseded:"当次控制已被替代"})[control.outcome]||"未确认生效";
  }
  function controlReceiptView(control) {
    const observedTime=value=>value?timestamp(value):"未确认";
    return '<h3 class="h4 mt-3">控制请求与生效依据</h3>'+terms([
      ["命令",control.command_id],["控制版本",control.control_version],["请求已登记",observedTime(control.requested_at)],
      ["节点收悉",observedTime(control.node_received_at)],["有效退出",observedTime(control.exit_confirmed_at)],
      ["生效时间",control.effective_at?timestamp(control.effective_at):null],["回执报告的代次",control.reported_generation],
      ["本次是否生效",operationControlOutcome(control)],["回执原因",control.reason]]);
  }
  function recordKind(kind) {
    return {attempt:"执行尝试",task:"任务等待",alert:"监督告警",inspector:"监察事件",observation_gap:"观测记录",
      control_decision:"控制决定",receipt_exception:"异常回执",stop_command:"停跑命令",intake:"受理消息",delivery:"外发回执"}[kind] || kind;
  }
  function observationGapCause(cause) {
    return {report_queue_unavailable:"节点观测队列不可用",terminal_report_drain_unavailable:"运行结束时未能发完观测记录",
      coordinator_observation_delivery_unavailable:"节点未能向协调端投递观测记录"}[cause] || "未登记";
  }
  async function loadScopeAdmin() {
    const page=route(),space=workspaceId,identity=accountIdentity?.principal_id,ticket=++scopeCatalogGeneration;
    if (!scopePages.includes(page) || !navPageAllowed(page)) return;
    const scoped=page==="scope-projects" && !engineeringMode;
    if (scoped && !space) return;
    const query=scoped?"?"+new URLSearchParams({workspace_id:space}):"";
    try {
      const data=await request("/v1/workbench/scope-admin"+query);
      if (ticket!==scopeCatalogGeneration || route()!==page || workspaceId!==space || identity!==accountIdentity?.principal_id) return;
      scopeCatalog=data;
      display();
    } catch(error) {
      if (ticket===scopeCatalogGeneration) throw error;
    }
  }
  function scopeCreateAction(kind) {
    if (!scopeCatalog) return "";
    const permitted=kind==="workspace" ? (scopeCatalog.can_create_workspace ?? scopeCatalog.platform) :
      engineeringMode ? scopeCatalog.workspaces.some(item=>item.status==="active") :
      scopeCatalog.workspaces.find(item=>item.id===workspaceId)?.can_create_project;
    return permitted ? btn(kind==="workspace"?"创建工作空间":"创建项目","platform_scope_edit",JSON.stringify({kind}),true) : "";
  }

  function scopeAdminView(kind) {
    let content=empty("正在读取管理范围。");
    if (scopeCatalog) {
      if (kind==="access") content=listing(["范围","成员主体","权限","操作"],scopeCatalog.members.map(item=>[
        esc(item.workspace_id ? item.workspace_id+" / "+(item.project_id||"工作空间") : "平台"),
        esc(item.principal_id),esc(item.action),btn("撤销授权","platform_scope_revoke",JSON.stringify(item))
      ]),"当前范围没有已登记授权。")+btn("分配授权","platform_scope_grant","",true);
      else {
        const projectScoped=kind==="project" && !engineeringMode;
        const selected=projectScoped && scopeCatalog.workspaces.find(item=>item.id===workspaceId);
        const rows=kind==="workspace"?scopeCatalog.workspaces:scopeCatalog.projects.filter(item=>!projectScoped||item.workspace_id===workspaceId);
        const heading=kind==="workspace"?"工作空间":"项目";
        const actions=item=>btn("编辑","platform_scope_edit",JSON.stringify({kind,item}))+
          (kind==="workspace" && item.can_manage_members && item.status==="active"?
            '<a class="btn btn-outline-secondary" href="'+esc(catalogUrl("members",{workspace:item.id}).href)+'" aria-label="'+
            esc("进入成员 · "+item.name)+'">进入成员</a>':"")+
          (kind==="workspace" && item.can_appoint_first?
            btn("指定首任管理员","platform_scope_first_admin",item.id):"");
        const scopeTitle=projectScoped?'当前工作空间 · '+(selected?.name || accessScope(workspaceId,null)):"";
        content='<div class="workbench-list-toolbar"><div>'+
          (scopeTitle?'<strong>'+esc(scopeTitle)+'</strong>':"")+
          '<span class="text-secondary" role="status">共 '+rows.length+' 项</span></div></div>'+
          '<div class="scope-catalog-table">'+listing([heading,"标识","归属","负责人","状态","操作"],rows.map(item=>[
            esc(item.name),esc(item.id),esc(item.organization_id||item.workspace_id),esc(item.owner_id||"未登记"),status(item.status),
            '<div class="cluster">'+actions(item)+'</div>'
          ]),"当前范围暂无记录。",heading+"管理列表")+'</div>';
      }
    }
    return '<section class="card workbench-scope-directory'+(kind==="access"?"":" workbench-design-table")+'"><div class="card-body">'+content+'</div></section>';
  }
  const optionalField=(name,title,value="")=>'<div><label for="scope-'+name+'" class="form-label">'+esc(title)+'</label><input class="form-control" name="'+name+
    '" id="scope-'+name+'" value="'+esc(value || "")+'"></div>';
  const requiredField=(name,title,value="")=>optionalField(name,title,value).replace('<input ','<input required ');
  function scopeSelect(name,title,options,value) {
    return '<div><label for="scope-'+name+'" class="form-label">'+esc(title)+'</label><select class="form-select" name="'+name+'" id="scope-'+name+'">'+
      options.map(([id,label])=>'<option value="'+esc(id)+'"'+(id===value?' selected':'')+'>'+esc(label)+'</option>').join("")+'</select></div>';
  }
  function platformDialog(title, content, formFields, submit, operation, options) {
    dialogContent(title,content + inputForm(formFields,submit,options),{platform:true,operation});
  }

  const membershipRoles={guest:"游客",reader:"只可读",editor:"可读写","system-admin":"系统管理员","space-admin":"空间管理员","super-admin":"内置超级管理员"};
  const basicMembershipRoles=Object.entries(membershipRoles).slice(0,3);
  const roleSummaries={guest:"查看工作空间概况",reader:"查看项目、测试任务、用例与归档结果",
    editor:"包含只可读权限，并可发起测试任务、处理澄清、编辑任务及维护用例",
    "system-admin":"管理平台账号与空间目录","space-admin":"管理本空间成员与项目目录",
    "super-admin":"系统身份授予全动作权限，办理时仍核对业务条件"};
  const memberState={active:"启用",pending:"待开通",disabled:"停用",removed:"已移出",channel_only:"渠道身份"};
  async function loadMembership() {
    const page=route(),identity=accountIdentity?.principal_id,space=workspaceId;
    if (!identity || !["access","members","administration-admins"].includes(page) || !navPageAllowed(page)) return;
    const scoped=page==="members";
    if (scoped && !space) return;
    const data=await request("/v1/workbench/memberships"+(scoped&&space?"?"+new URLSearchParams({workspace_id:space}):""));
    if (route()===page && accountIdentity?.principal_id===identity && (!scoped||space===workspaceId)) {
      membershipData={page,space,data};
      const openExplanation=scoped && roleHelpLink();
      const redirectExplanation=openExplanation && !location.hash.startsWith("#members/roles");
      if (redirectExplanation) {
        const url=new URL(location.href);
        const role=linkedMembershipRole();
        url.hash="members/roles"+(role?"/"+role:"");
        history.replaceState(history.state,"",url);
      }
      display();
      if (redirectExplanation) region.querySelector(".membership-role-help summary")?.focus();
    }
  }
  function linkedMembershipRole() {
    const key=location.hash.split("/").at(-1);
    return ["guest","reader","editor","space-admin"].includes(key)?key:"";
  }
  function membershipRoleHelp(open=false,selected="") {
    const roles=selected==="space-admin"?[...basicMembershipRoles,[selected,membershipRoles[selected]]]:basicMembershipRoles;
    return '<details class="membership-role-help mt-2"'+(open?' open':'')+'>'+
      '<summary class="text-primary">查看角色说明</summary><dl class="mt-2 mb-1">'+
      roles.map(([key,label])=>'<dt'+(key===selected?' aria-current="true"':'')+'>'+esc(label)+
        '</dt><dd class="text-secondary">'+esc(roleSummaries[key])+'</dd>').join("")+
      '</dl><p class="form-hint mb-2">基础角色适用于整个工作空间。管理职责及专项权限依各自条件判断。</p></details>';
  }
  function memberRoleCatalog() {
    const data=membershipData?.page==="access"?membershipData.data:null;
    if (!data) return panel("角色权限",empty("正在读取角色与权限。"));
    const [section="",key=""]=location.hash.slice(1).split("/").slice(1);
    const roleKeys=Object.keys(membershipRoles);
    const links='<nav class="nav nav-tabs workbench-role-tabs" aria-label="角色权限">'+
      [["#access","角色定义",section!=="permissions"],["#access/permissions","权限目录",section==="permissions"]]
       .map(([href,label,current])=>'<a class="nav-link'+(current?' active" aria-current="page':'')+'" href="'+href+'">'+label+'</a>').join("")+'</nav>';
    const chosen=membershipRoles[key]?key:"";
    const roleRows=roleKeys.map(role=>[esc(membershipRoles[role]),role==="super-admin"?"系统身份":role.endsWith("-admin")?"管理职责":"基础角色",
      role==="super-admin"?"平台及所有工作空间":role==="system-admin"?"平台":"工作空间",esc(roleSummaries[role]),
      '<a href="#access/permissions/'+encodeURIComponent(role)+'">查看'+esc(membershipRoles[role])+'权限</a>']);
    const condition=row=>row.action==="task.evidence.read"?"原始证据须有对象专项职责，按源空间复核":
      row.action.includes("archived")?"仅适用于已归档报告":
      !row.roles.length?"由专项职责及对象当前状态决定":
      row.roles.some(role=>role.endsWith("-admin"))?"须持当前作用域的管理任命":"须有有效的空间成员关系";
    const rows=data.catalog.filter(row=>!chosen||chosen==="super-admin"||row.roles.includes(chosen)).map(row=>[
      esc(row.name),esc(row.platform?"平台":"工作空间"),esc(chosen==="super-admin"?"内置超级管理员 · 系统身份":row.roles.map(id=>membershipRoles[id]).join("、")||"专项条件"),
      esc(row.action),esc(chosen==="super-admin"
        ? ["workspace.delivery.send","workspace.delivery.retry"].includes(row.action)?"仍须独立批准当前报告、渠道和目的地":"仍须满足对象状态、版本及适用的职责分离条件"
        :condition(row))]);
    if (section==="permissions") {
      const title=chosen?membershipRoles[chosen]+"的权限":"权限目录";
      const heading='<h2 class="'+(chosen?"card-title":"visually-hidden")+'">'+esc(title)+'</h2>';
      return directoryCard("permissions",title,links+heading,
        listing(["权限","作用域","适用角色","动作","操作说明／适用条件"],rows,"暂无权限。",title));
    }
    return directoryCard("roles","角色定义",links+'<h2 class="visually-hidden">角色定义</h2>',
      listing(["角色","角色类型","作用域","权限摘要","操作"],roleRows,"暂无角色。","角色定义"));
  }
  function platformAppointmentView(){
    const data=membershipData?.page==="administration-admins"?membershipData.data:null;
    if(!data)return '<p class="text-secondary" role="status">正在读取管理任命。</p>';
    const assignments=(data.platform_appointments||[]).filter(a=>!a.ended_at);
    return listing(["账号","任命时间","操作"],assignments.map(a=>[esc(a.name),esc(timestamp(a.appointed_at)),
      accountIdentity?.superadministrator?btn("解除任命","platform_membership_write",JSON.stringify({operation:"platform_admin",principal_id:a.principal_id,expected_id:a.id,appointed:false})):""]),"保底管理员由系统保护。")+
      (accountIdentity?.superadministrator?'<div class="cluster mt-3">'+btn("指定管理员","platform_membership_platform_admin","",true)+'</div>':"");
  }

  function selectedMembership(data) {
    const selected=roleHelpLink()?null:location.hash.split("/")[1];
    return selected ? data.members?.find(member=>String(member.id)===selected) : null;
  }
  function membershipView() {
    const data=membershipData?.page==="members"&&membershipData.space===workspaceId?membershipData.data:null;
    if (!workspaceId) return panel("成员",empty("请先选择工作空间。"));
    if (!data) return panel("成员",empty("正在读取成员。"));
    const help=roleHelpLink();
    const member=selectedMembership(data);
    const back='<a class="mb-3 d-inline-block" href="#members">返回成员列表</a>';
    if (member) {
      const writable=data.manage&&member.state!=="removed"&&!member.system_identity;
      const blob={id:member.id,version:member.version};
      const controls=writable?[
        btn("更改角色","platform_membership_role",String(member.id),true),
        btn(member.space_admin?"解除管理员":"指定管理员","platform_membership_write",JSON.stringify({...blob,operation:"space_admin",appointed:!member.space_admin})),
        btn("移出本空间","platform_membership_write",JSON.stringify({...blob,operation:"remove"}))
      ].join(""):"";
      const history=(data.history||[]).filter(event=>event.result?.id===member.id);
      const accountState={active:"启用",pending:"待开通",disabled:"停用",deleted:"已删除",channel_only:"仅渠道身份"}[member.account_state]||"未记录";
      const userLink=accountIdentity?.administrator&&member.username&&member.account_state!=="deleted"?
        '<a href="'+esc(channelUserLink(member.username))+'">查看用户详情</a>':"";
      return '<div class="workbench-member-detail stack">'+back+
        panel("用户信息",terms([["姓名",member.name],["平台账号",member.username||"—"],
          ["邮箱",member.email||"—"],["账号状态",accountState]])+userLink)+
        panel("空间成员关系",terms([["工作空间",accessScope(workspaceId,null)],["空间角色",membershipRoles[member.base_role]],
        ["管理职责",member.system_identity?"内置超级管理员":member.space_admin?"空间管理员":"普通成员"],
        ["成员关系",member.removed_at!=null?"已移出":"已加入"]])+
        (controls?'<div class="workbench-detail-actions cluster">'+controls+'</div>':""))+
        panel("历史",listing(["时间","操作","原因"],history.map(e=>[esc(timestamp(e.at)),esc(e.action),esc(e.reason)]),"暂无历史记录。"))+'</div>';
    }
    if(!help&&location.hash.startsWith("#members/")){
      return back+panel("成员详情",empty("该成员不存在，或当前账号无权查看。"));
    }
    const rows=(data.members||[]).filter(m=>m.state!=="removed");
    const filters=[["","全部",rows.length],...basicMembershipRoles.map(([role,label])=>
      [label,label,rows.filter(member=>member.base_role===role).length])];
    const scopeNote="角色应用于整个工作空间，含当前及未来项目和直属业务对象。";
    return '<section class="card member-directory" aria-label="空间成员"><div class="card-body">'+
      '<fieldset class="member-segments"><legend class="visually-hidden">按角色筛选</legend>'+
      filters.map(([value,label,count],index)=>'<label><input class="visually-hidden" type="radio" name="member-role-segment" value="'+esc(value)+'"'+
        (index===0?' checked':'')+'><span>'+esc(label)+' <small aria-hidden="true">'+count+'</small></span></label>').join("")+'</fieldset>'+
      '<div class="cluster member-tools">'+
      '<select id="membership-role-filter" class="form-select" aria-label="按角色筛选"><option value="">所有角色</option>'+
      filters.slice(1).map(([value,label])=>'<option value="'+esc(value)+'">'+esc(label)+'</option>').join("")+'</select>'+
      '<label class="member-search"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10" cy="10" r="6"/><path d="m14.5 14.5 5 5"/></svg>'+
      '<input id="membership-search" class="form-control" type="search" aria-label="搜索成员" placeholder="搜索姓名或角色"></label></div>'+
      (help?membershipRoleHelp(true,linkedMembershipRole()):"")+
      listing(["成员","邮箱","角色","管理职责","状态","加入／邀请日期","操作"],rows.map(m=>[
        '<a class="member-name" href="#members/'+esc(m.id)+'"><span class="member-avatar'+(m.system_identity?' member-avatar-system':'')+
        '" aria-hidden="true" data-initial="'+esc(Array.from(m.name||m.username||"·")[0])+'">'+(m.system_identity?
          '<svg viewBox="0 0 24 24"><path d="'+shieldIcon+' M8.5 12l2.5 2.5 4.5-5"/></svg>':"")+'</span>'+esc(m.name)+'</a>',
        esc(m.email||"—"),'<span class="member-role-chip" data-role="'+esc(m.base_role)+'">'+esc(membershipRoles[m.base_role])+'</span>',
        m.system_identity?"内置超级管理员":m.space_admin?"空间管理员":"—",
        '<span class="member-list-state" data-state="'+esc(m.state)+'">'+esc(memberState[m.state])+'</span>',esc(timestamp(m.joined_at)),
        '<a href="#members/'+esc(m.id)+'">查看详情</a>'
      ]),"当前没有可见成员。","工作空间成员")+
      '<p class="member-filter-empty" hidden>没有符合条件的成员。</p><footer class="minimals-member-footer">'+
      '<span class="member-directory-count" role="status">共 '+rows.length+' 位成员</span><p class="member-scope-footer">'+scopeNote+'</p></footer></div></section>';
  }
  function firstAdminPicker() {
    return '<label class="form-label" for="first-admin-search">姓名、账号或邮箱</label>'+
      '<div class="account-directory-search-controls mb-2"><input class="form-control" id="first-admin-search" type="search" maxlength="160">'+
      '<button class="btn btn-outline-secondary" id="first-admin-find" type="button">查找账号</button></div>'+
      '<label class="form-label required" for="first-admin-candidate">具名受任人</label>'+
      '<select class="form-select" id="first-admin-candidate" name="first_admin_id" required><option value="">先查找已开通账号</option></select>'+
      '<p class="form-hint" id="first-admin-results" role="status"></p>';
  }
  function bindFirstAdminPicker() {
    const field=$("#first-admin-search"), selector=$("#first-admin-candidate"), info=$("#first-admin-results");
    let generation=0;
    const find=async()=>{
      const query=field.value.trim(), ticket=++generation;
      selector.replaceChildren(new Option("请选择已开通账号",""));
      if(!query){ info.textContent="请输入姓名、账号或邮箱。";return; }
      info.textContent="正在查找…";
      try{
        const results=await request("/v1/workbench/account-admin/accounts?"+new URLSearchParams({q:query}));
        if(ticket!==generation || !selector.isConnected) return;
        const available=results.filter(item=>item.active && item.activated);
        for(const account of available) selector.add(new Option(account.display_name+" · "+account.username,account.principal_id));
        info.textContent=available.length?available.length+" 个可用账号":"没有符合条件的可用账号。";
      }catch(error){if(ticket===generation && selector.isConnected) info.textContent=error.message;}
    };
    $("#first-admin-find").addEventListener("click",find);
    field.addEventListener("keydown",event=>{if(event.key==="Enter"){event.preventDefault();find();}});
  }
  function membershipDialog(title,fields,read,{saved=loadMembership,firstAdmin=false}={}) {
    const key=crypto.randomUUID();
    dialogContent(title,'<form id="membership-form">'+fields+
      '<label class="form-label mt-3" for="membership-reason">原因</label><input id="membership-reason" class="form-control" maxlength="500" required>'+
      '<div id="membership-preview" class="mt-3" aria-live="polite"></div><div class="invalid-feedback d-block" id="membership-error" role="alert"></div>'+
      '<div class="cluster mt-3"><button class="btn btn-outline-secondary" type="button" id="membership-cancel">取消</button>'+
      '<button class="btn btn-primary" type="submit">预览影响</button></div></form>');
    $("#membership-cancel").addEventListener("click",()=>dialog.close());
    let previewKey=null, refreshedVersion=null, invalid=false;
    $("#membership-form").addEventListener("keydown",event=>{
      if(event.key==="Escape"){
        event.preventDefault();event.stopPropagation();
        const explanation=event.target.closest(".membership-role-help[open]");
        if(explanation){explanation.open=false;explanation.querySelector("summary").focus();}
        else dialog.close();
      }
    });
    $("#membership-form").addEventListener("submit",async event=>{
      event.preventDefault();
      const submit=event.target.querySelector('button[type=submit]');
      submit.disabled=true;
      try {
        if(invalid)return;
        const change=read();
        if(refreshedVersion!=null)change.version=refreshedVersion;
        const payload={request_key:key,reason:$("#membership-reason").value,change};
        const signature=JSON.stringify(payload);
        if(signature!==previewKey){
          const preview=await request("/v1/workbench/memberships/preview",payload);
          $("#membership-preview").innerHTML=terms([["成员",preview.after.name||preview.before.name||preview.after.principal_id],
            ["范围",preview.workspace_id?accessScope(preview.workspace_id,null):"平台"],
            ["增加权限",preview.added.map(actionName).join("、")||"无"],
            ["移除权限",preview.removed.map(actionName).join("、")||"无"]]);
          previewKey=signature;
          submit.textContent="确认提交";
          return;
        }
        await request("/v1/workbench/memberships",payload);
        $("#dialog")?.close?.();
        await saved();
        notice(firstAdmin?"首任空间管理员任命已保存。":"成员变更已保存。");
      } catch(error){
        const feedback=$("#membership-error");
        previewKey=null; submit.textContent="预览影响"; $("#membership-preview").replaceChildren();
        if(firstAdmin && error.status===409){
          feedback.textContent=/must be available/.test(error.message)?
            "所选账号当前不可用，请重新选择已开通账号。":"空间或成员关系已变化，请关闭并从最新空间目录重新办理。";
          invalid=!/must be available/.test(error.message);
          if(invalid) await loadScopeAdmin();
        }else if(error.status===409&&/keep an available administrator/.test(error.message)){
          feedback.textContent="该空间必须留有一位可用管理员。请先指定另一位管理员，再办理解除或移出。";
        }else if(error.status===409){
          await loadMembership();
          const attempted=read();
          const latest=membershipData?.data?.members?.find(member=>member.id===attempted.id&&member.state!=="removed");
          if(latest){refreshedVersion=latest.version;feedback.textContent="成员关系已被更新。已保留你的输入并刷新版本，请重新预览影响。";}
          else{invalid=true;feedback.textContent="当前关系已变化。请取消并从最新列表重新打开。";}
        }else{feedback.textContent=error.message;}
      }
      finally{submit.disabled=false;}
    });
  }
  document.addEventListener("input",event=>{
    if(!["membership-search","membership-role-filter"].includes(event.target.id)&&event.target.name!=="member-role-segment")return;
    const directory=event.target.closest(".member-directory");
    if(!directory)return;
    const query=$("#membership-search")?.value.trim().toLocaleLowerCase()||"";
    const selector=$("#membership-role-filter");
    if(event.target.name==="member-role-segment")selector.value=event.target.value;
    if(event.target===selector){
      const segment=[...directory.querySelectorAll('[name="member-role-segment"]')].find(button=>button.value===selector.value);
      if(segment)segment.checked=true;
    }
    const role=selector.value;
    const rows=[...directory.querySelectorAll("tbody tr")];
    rows.forEach(row=>{
      row.hidden=(!!query&&!row.textContent.toLocaleLowerCase().includes(query))||(!!role&&row.cells[2]?.textContent!==role);
    });
    const count=rows.filter(row=>!row.hidden).length;
    directory.querySelector(".member-directory-count").textContent=count===rows.length?
      "共 "+rows.length+" 位成员":"显示 "+count+" 位，共 "+rows.length+" 位成员";
    directory.querySelector(".member-filter-empty").hidden=!rows.length||count>0;
  });

  async function loadAccess() {
    if (route()!=="access" || !isSignedIn()) return;
    const identity=accountIdentity?.principal_id;
    const next=await request("/v1/workbench/access");
    if (identity!==accountIdentity?.principal_id || route()!=="access") return;
    accessData=next;
    display();
  }

  const accessLink=(section,id="",tab="")=>"#access/"+section+(id?"/"+encodeURIComponent(id):"")+(tab?"/"+tab:"");
  const taskActionNames={
    "task.read":"查看测试任务","task.list":"列出测试任务","task.create":"发起测试任务",
    "task.evidence.read":"查看原始证据","task.clarify":"答复澄清","task.control":"管理执行",
    [taskControlPermission]:"暂停、恢复、停止和取消任务",
    "task.accept":"验收任务","task.review.decide":"审核任务"
  };
  const actionName=id=>accessData?.catalog.find(item=>item.action===id)?.name || taskActionNames[id] || id;
  function delegationLossReason(reason) {
    return {role_source_removed:"当前角色已不再提供该对象权限",evidence_policy_removed:"项目不再允许委托读取证据",
      resource_narrowed:"委托人缩小了任务范围",legacy_unclassified:"旧记录未登记原因"}[reason]||"旧记录未登记原因";
  }
  function accessScope(workspace,project) {
    if (!workspace) return "平台";
    const w=overview?.workspaces?.find(row=>row.id===workspace)?.name||workspace;
    const p=overview?.projects?.find(row=>row.workspace_id===workspace&&row.id===project)?.name||project;
    return p ? w+" / "+p : w;
  }
  const assignableAccessRole=r=>r?.kind==="custom"||(r?.kind==="builtin"&&r.workspace_id&&r.project_id);
  function accessView() {
    if (!accessData) return panel("访问管理",empty("正在读取当前账号可见的角色。"));
    const [,section="users",key,tab="profile"]=location.hash.slice(1).split("/");
    let id="";
    try { id=key?decodeURIComponent(key):""; } catch { return panel("访问管理",empty("无效的访问管理链接。")); }
    const {users,roles,assignments,effective_permissions:permissions,provisioned_permissions:provisioned,catalog,history,platform_manager:manager,authority}=accessData;
    const href=(label,url)=>'<a href="'+esc(url)+'">'+esc(label)+'</a>';
    const tabs='<nav class="nav nav-tabs mb-3" aria-label="访问管理">'+[
      ["users","用户"],["roles","角色"],["permissions","权限目录"],["history","变更历史"]
    ].map(([k,label])=>'<a class="nav-link'+(section===k?' active" aria-current="page':'')+'" href="'+accessLink(k)+'">'+label+'</a>').join("")+'</nav>';
    const mutable=authority==="roles";
    if (section==="users" && id) {
      const user=users.find(row=>row.principal_id===id);
      if (!user) return tabs+empty("当前账号无权查看此用户，或该用户不存在。");
      const subtabs='<div class="cluster mb-3">'+[["profile","账号概况"],["roles","角色分配"],["effective","有效权限"]]
        .map(([k,label])=>href(label,accessLink("users",id,k))).join("")+'</div>';
      const rolesFor=assignments.filter(a=>a.principal_id===id && !a.revoked_at && (!a.expires_at||a.expires_at>Date.now()/1000));
      const permitted=permissions.filter(p=>p.principal_id===id);
      const reserved=(provisioned||[]).filter(p=>p.principal_id===id);
      const permissionRows=entries=>entries.map(p=>[esc(actionName(p.action)),esc(p.role_name),
        esc(accessScope(p.workspace_id,p.project_id)),esc(p.object_kind+" / "+p.object_id)]);
      const headers=["权限","来源角色","实际作用域","对象"];
      const details={
        profile:()=>terms([["账号",user.username],["主体",user.principal_id],["状态",user.state==="pending"?"待开通":user.active?"启用":"停用"],
          ["涉及的工作空间",[...new Set(rolesFor.map(a=>roles.find(r=>r.id===a.role_id)?.workspace_id).filter(Boolean))].map(w=>accessScope(w,null)).join("、")||"暂无"]])+
          (manager&&!user.protected&&id!==accessData.actor?btn(user.active?"停用账户":"恢复账户","platform_account_status",
            JSON.stringify({username:user.username,active:!user.active})):""),
        roles:()=>listing(["角色","作用域","覆盖范围","操作"],rolesFor.map(a=>{
          const r=roles.find(r=>r.id===a.role_id);
          const actions=mutable&&(assignableAccessRole(r)||r?.kind==="transition")&&id!==accessData.actor ?
            (r?.kind==="custom"&&r.workspace_id&&!r.project_id ? btn("编辑覆盖范围","platform_role_coverage",a.id) : "")+
            btn("移除角色","platform_role_remove",a.id) : "";
          return [esc(r?.name||a.role_id),esc(accessScope(r?.workspace_id,r?.project_id)),
            a.includes_projects?"含现有及新增项目":r?.project_id?"仅本项目":"仅本级",actions];
        }),"暂无有效角色分配。","角色分配")+
          (mutable&&id!==accessData.actor&&roles.some(r=>assignableAccessRole(r)&&!r.archived_at)?btn("分配角色","platform_role_assign",id,true):""),
        effective:()=>user.state==="pending" || user.state==="disabled"?
          '<p class="text-secondary" role="status">'+
          (user.state==="disabled"?"账号已停用。预配权限在停用期间不可用于业务操作。":"账号待开通。预配权限在开通前不可用于业务操作。")+'</p>'+
          listing(["权限","来源角色","预配作用域","对象"],permissionRows(reserved),"暂无预配权限。","预配权限"):
          listing(headers,permissionRows(permitted),"当前没有有效权限。","有效权限"),
      };
      return tabs+'<div class="mb-3">'+href("返回用户列表",accessLink("users"))+'</div>'+
        panel(user.name,subtabs+(details[tab]||details.profile)());
    }
    if (section==="roles" && id) {
      const role=roles.find(r=>r.id===id);
      if (!role) return tabs+empty("该角色不可见。");
      const members=assignments.filter(a=>a.role_id===id&&!a.revoked_at);
      return tabs+'<div class="mb-3">'+href("返回角色列表",accessLink("roles"))+'</div>'+panel(role.name,
        terms([["管理归属",accessScope(role.workspace_id,role.project_id)],["用途",role.description],["版本",role.version]])+
        listing(["权限","技术键"],role.actions.map(a=>[esc(actionName(a)),esc(a)]),"暂无权限。")+
        (mutable?(role.kind==="custom"&&!role.archived_at?btn("编辑角色","platform_role_edit",id)+btn("归档角色","platform_role_archive",id)+
          btn("批量分配","platform_role_batch",id):"")+
          (role.kind!=="transition"?btn("复制角色","platform_role_copy",id):"")+
          (role.kind==="builtin"&&assignableAccessRole(role)?btn("批量分配","platform_role_batch",id):""):""))+
        panel("成员",listing(["用户","覆盖","分配版本"],members.map(a=>[esc(users.find(u=>u.principal_id===a.principal_id)?.name||a.principal_id),
          a.includes_projects?"含子项目":"仅本级",esc(a.version)]),"暂无成员。"))+
        panel("历史",listing(["时间","操作者","操作"],history.filter(e=>e.subject.includes('"'+id+'"')).map(e=>[esc(timestamp(e.at)),esc(e.actor),esc(e.event)]),"暂无可见历史。"));
    }
    const narrowing=section==="users"?'<div class="row g-2 mb-3"><div class="col-sm">'+scopeSelect("user_state","账号状态",
      [["","全部状态"],["启用","启用"],["待开通","待开通"],["停用","停用"]],"")+'</div><div class="col-sm">'+scopeSelect("user_scope","工作空间",
      [["","全部工作空间"],...(overview?.workspaces||[]).map(w=>[w.id,w.name])],"")+'</div></div>':"";
    const searchable=(title,rows,headers,emptyText,extra="")=>panel(title,
      '<label class="form-label" for="access-filter">搜索</label><input class="form-control mb-3" id="access-filter" type="search" placeholder="输入名称或范围">'+
      narrowing+'<div id="access-results">'+listing(headers,rows,emptyText,title)+'</div>'+
      '<p id="access-empty-result" class="text-secondary" role="status" hidden>没有符合筛选条件的记录。</p>'+extra);
    if (section==="roles") return tabs+searchable("角色",roles.map(r=>[
      href(r.name,accessLink("roles",r.id)),esc(accessScope(r.workspace_id,r.project_id)),esc(r.actions.length),r.archived_at?"已归档":"有效"
    ]),["角色","管理归属","权限数","状态"],"暂无角色。",mutable&&(manager||accessData.editable_scopes.length)?btn("新建角色","platform_role_edit","",true):"");
    if (section==="permissions") return tabs+searchable("权限目录",catalog.map(a=>[
      esc(a.name),esc(a.action),esc(["平台","工作空间","项目"].filter((_,i)=>[a.platform,a.workspace,a.project][i]).join("、")),
      roles.filter(r=>r.actions.includes(a.action)).map(r=>href(r.name,accessLink("roles",r.id))).join(" · ")
    ]),["权限","技术键","适用层级","包含该权限的角色"],"暂无权限。");
    if (section==="history") return tabs+panel("变更历史",listing(["时间","操作者","操作","原因"],history.map(e=>[
      esc(timestamp(e.at)),esc(e.actor),esc(e.event),esc(e.reason)
    ]),"没有可见记录。","变更历史"));
    return tabs+searchable("用户",users.map(u=>[
      href(u.name,accessLink("users",u.principal_id)),esc(u.username),
      u.state==="pending"?"待开通":u.active?"启用":"停用",
      esc(assignments.filter(a=>a.principal_id===u.principal_id&&!a.revoked_at).map(a=>roles.find(r=>r.id===a.role_id)?.name).filter(Boolean).join("、")||"尚无角色")
    ]),["用户","账号","状态","角色"],"没有可见用户。",manager?btn("邀请用户","platform_account_provision","",true):"");
  }

  async function previewRoleChange(change, reason) {
    const payload={change,reason};
    const draft=await request("/v1/workbench/access",payload);
    const items=(list)=>list.length?listing(["主体","范围","动作","对象"],list.map(([p,w,project,a,k,id])=>
      [esc(accessData.users.find(u=>u.principal_id===p)?.name||p),esc(accessScope(w,project)),esc(actionName(a)),esc(k+" / "+id)]),
      "暂无影响。") : empty("无");
    const batch=(items,applied=false)=>listing(["主体","结果"],items.map(item=>[
      esc(accessData.users.find(u=>u.principal_id===item.principal_id)?.name||item.principal_id),
      {applied:applied?"已分配":"可办理",existing:"已分配",rejected:"不可办理，可重新尝试"}[item.status]
    ]),"没有可办理的成员。");
    const retained=listing(["主体","范围","动作","对象","仍有效的来源"],(draft.impact.retained||[]).map(({permission:p,sources})=>[
      esc(accessData.users.find(u=>u.principal_id===p[0])?.name||p[0]),esc(accessScope(p[1],p[2])),
      esc(actionName(p[3])),esc(p[4]+" / "+p[5]),esc([...new Set(sources.map(source=>source.role_name))].join("、"))
    ]),"无仍有效的相关权限。","保留有效权限");
    const results=draft.impact.change.results;
    const proposal=change.operation==="save_role"?
      terms([["角色",change.name],["作用域",accessScope(change.workspace_id,change.project_id)],
        ["提交后的权限",change.actions.map(actionName).join("、")||"无"]]):
      ["assign","assign_batch","change_coverage"].includes(change.operation)?
        terms([["覆盖范围",change.includes_projects?"包括该空间现有及新增项目":"仅所选层级"]]):"";
    platformDialog("权限影响预览",proposal+'<h3>新增有效权限</h3>'+items(draft.impact.added)+'<h3>保留有效权限</h3>'+retained+'<h3>失去有效权限</h3>'+items(draft.impact.removed)+
      (results?batch(results):"")+
      '<button type="button" id="access-renew-preview" class="btn btn-outline-secondary mt-2" hidden>保留修改并重新预览</button>',
      "", "确认并保存",async()=>{
        let saved;
        try {saved=await request("/v1/workbench/access",{...payload,preview:draft.preview});}
        catch(error){
          if(error.status===409) $("#access-renew-preview").hidden=false;
          throw error;
        }
        await refreshOverview();
        await loadAccess();
        if(results){
          const final=saved.impact.change.results;
          const retry=final.filter(row=>row.retryable).map(row=>row.principal_id);
          dialogContent("批量分配结果",batch(final,true)+(retry.length?btn("仅重试未完成项","platform_role_batch",
            JSON.stringify([change.role_id,retry])):"")+close());
          return false;
        }
      });
    $("#access-renew-preview").addEventListener("click",async()=>{
      try {
        await loadAccess();
        const current={...change};
        if (["assign","assign_batch"].includes(current.operation)){
          current.role_version=accessData.roles.find(r=>r.id===current.role_id)?.version??current.role_version;
        } else if (["change_coverage","remove"].includes(current.operation)){
          current.expected_version=accessData.assignments.find(a=>a.id===current.id)?.version??current.expected_version;
        } else if(current.expected_version){
          current.expected_version=accessData.roles.find(r=>r.id===current.id)?.version??current.expected_version;
        }
        await previewRoleChange(current,reason);
      } catch(error){$("#dialog-error").textContent=error.message;}
    });
    return false;
  }

  async function loadDirect() {
    const task = scopedTask();
    if (directDetail?.task.id !== task?.id) directTab="attempts";
    directDetail = null;
    if (!task) return;
    try {
      const detail = await request(taskScopeRoute(task.id) + "/details");
      if (scopedTask() !== task) return;
      if (!taskControlDto(detail) && !taskControlDto(task) && !engineeringMode &&
          task.workspace_id && !task.attribution_pending) {
        const control=await request(taskControlEndpoint(task.id)).catch(()=>null);
        if (scopedTask()!==task||route()!=="task") return;
        if (control) detail.task_control=control;
      }
      directDetail = detail;
      displayDirect();
      if (!task.attribution_pending) void loadDirectContent(task,detail);
      if (!engineeringMode && route()==="task") void loadMasterQuestions();
    } catch (error) {
      if (scopedTask() === task && error.status !== 404) notice(error.message);
    }
  }

  async function loadDirectContent(task,detail) {
    const endpoints=["content","manual-artifacts"];
    const results=await Promise.allSettled(endpoints.map(name=>request(taskScopeRoute(task.id)+"/"+name)));
    if(directDetail!==detail||scopedTask()!==task||route()!=="task") return;
    detail.pageContent=Object.fromEntries(endpoints.map((name,index)=>[name,results[index]]));
    const body=$("#task-detail-content"),artifacts=$("#task-detail-artifacts");
    if(body) body.innerHTML=taskContentBody(task,detail.pageContent.content);
    if(artifacts) artifacts.innerHTML=taskArtifactsBody(task,detail.pageContent["manual-artifacts"]);
  }

  function unavailableTaskSection(result) {
    if(!result) return '<p role="status">正在读取…</p>';
    return empty([403,404].includes(result.reason?.status)?"当前身份无法读取此区内容。":"暂时无法读取，请刷新任务后重试。");
  }

  function taskContentBody(task,result) {
    if(result?.status!=="fulfilled") return unavailableTaskSection(result);
    const data=result.value;
    return listing(["用例","步骤","预期","版本","操作"],data.cases.map(item=>[
      esc(item.title),esc(item.description),esc(item.expected),esc(item.version),
      data.can_write_cases?btn("编辑用例","platform_edit_task_case",JSON.stringify([task.id,item.id])):""
    ]),"暂无用例。","任务用例")+'<div class="cluster mt-2">'+
      (data.can_edit?btn("编辑任务目标","platform_edit_task_goal",task.id):"")+
      (data.can_write_cases?btn("新增用例","platform_edit_task_case",JSON.stringify([task.id,null])):"")+'</div>';
  }

  function taskArtifactsBody(task,result) {
    if(result?.status!=="fulfilled") return unavailableTaskSection(result);
    const data=result.value;
    return listing(["标题","人工记录","提交人","尝试 / 代次","提交时间"],data.records.map(row=>[
      esc(row.title),esc(row.result),esc(row.submitter),esc(row.attempt_id+" / "+row.generation),esc(timestamp(row.submitted_at))
    ]),"暂无人工执行产物。","人工执行产物")+
      (data.submission?btn("提交人工执行产物","platform_manual_artifact_submit",task.id):"");
  }

  function taskTimeline(steps, note) {
    const firstIncomplete=steps.findIndex(([,done])=>!done);
    return '<ol class="task-steps" aria-label="任务阶段">'+steps.map(([name,done],index)=>{
      const current=index===firstIncomplete;
      const state=done?"已完成":current?"当前":"未开始";
      return '<li data-stage="'+state+'"'+(current?' aria-current="step"':'')+
        (done && steps[index+1]?.[1]?' data-connection="complete"':'')+'>'+
        '<span class="task-step-marker" aria-hidden="true">'+(done?'✓':index+1)+'</span>'+
        '<strong>'+name+'</strong><small>'+state+'</small>'+
        (current && note?'<span class="task-step-note">'+note+'</span>':'')+'</li>';
    }).join("")+'</ol>';
  }

  const demandProgressNotes = {
    needs_clarification:"待澄清",plan_proposed:"待采纳计划",waiting:"待补充依据",rework:"返工中",
    awaiting_acceptance:"尚未归档",acceptance_blocked:"归档受阻"
  };
  function demandSteps(progress) {
    return [["需求受理",true],["制定计划",progress.plan_accepted],["执行",progress.execution_submitted],
      ...(progress.review_approved?[["独立审核",true]]:[]),
      ...(progress.report_archived?[["归档",true]]:[])];
  }
  function taskHeaderProgress(task, latest, detail) {
    const progress=detail.progress||{};
    if (progress.kind==="master") {
      if(progress.report_archived) return ["已归档",""];
      if(progress.state==="waiting") return ["等待中","查看关联工作项的等待原因"];
      if(progress.execution_submitted) return ["独立审核","由系统按核验证据生成结论"];
      if(progress.plan_accepted) return ["执行","查看已放行的关联工作项"];
      if(progress.state==="plan_proposed") return ["计划已提交","查看当前计划及放行状态"];
      return ["制定计划","查看规划委派"];
    }
    if (progress.kind==="demand") {
      const next={
        planning:"等待测试负责人制定测试计划",needs_clarification:"等待需求发起人回答澄清问题",
        plan_proposed:"等待有权负责人审阅并采纳计划",waiting:"核对等待工作项的目标或放行依据",
        rework:"核对退回工作项并补齐证据",
      };
      if(["awaiting_acceptance","acceptance_blocked"].includes(progress.state)) return ["尚未归档",""];
      const phase=demandSteps(progress).find(([,done])=>!done)?.[0]||"已归档";
      if (progress.report_archived) return ["已归档",""];
      return [phase,next[progress.state]||({执行:"确认工作项执行进展",审核:"等待独立审核工作项",
        验收:"等待指定验收人处理报告",归档:"等待归档报告"})[phase]||"等待当前阶段的办理结果"];
    }
    if (progress.report_archived || latest?.status==="archived") return ["已归档",""];
    if(task.lifecycle==="archived") return ["任务已结束",""];
    if (progress.acceptance_returned || progress.review_state==="rework_requested" || latest?.status==="rework_requested") {
      return ["返工",latest?.rework_task_id?"进入关联返工任务":"按退回意见补齐证据"];
    }
    if (progress.review_state==="awaiting_acceptance" || latest?.status==="awaiting_acceptance") return ["尚未归档",""];
    if (detail.plan_item_wait) return ["执行","测试负责人核对等待原因和放行依据"];
    if (detail.transfer) return ["执行","核对停跑回执和副作用，再确认转入"];
    if (["stop_pending","stopped","manual"].includes(detail.execution_state) || task.status==="blocked") {
      return ["执行","核对阻塞原因和恢复条件"];
    }
    if (progress.review_state==="review_pending" || latest?.status==="review_pending") return ["审核","等待独立审核人处理执行证据"];
    if (task.role_id==="test-worker" && progress.execution_submitted) return ["执行已提交",""];
    const phase=({"test-leader":"制定计划","test-auditor":"审核","test-repeator":"重测","test-asset":"资产处理"})[task.role_id]||"执行";
    const pending=({received:"等待任务冻结并放行",ready:"等待执行节点领取任务",running:"等待执行节点提交结果",
      submitted:"核对已提交结果"})[task.status]||"查看当前处理记录";
    return [phase,pending];
  }
  function directStage(task, review, detail) {
    const progress=detail.progress || {};
    if (progress.kind==="master") {
      const p=progress,done=p.settled,control=detail.control||{}, stopped=["cancelled","canceled","stopped","closed"].includes(control.state);
      const blocked=!done&&!p.running&&p.last_review==="blocked"&&p.execution_submitted;
      const delivered=done&&(p.delivery==="channel_accepted"||p.delivery==="delivered");
      const later=stopped?"未继续":"未到达";
      const rows=[
        [detail.origin_intake?"受理建单":"创建任务",true,"已创建"],
        ["分派承接",p.accepted,p.accepted?"已承接":"等待承接"],
        ["测试规划",p.plan_accepted,p.plan_accepted?"已生效":p.planned?"部分就绪":p.accepted?"制定中":later],
        ["测试执行",done,done?"已核验":p.execution_submitted?"本轮已提交":p.running?(p.last_review?"补测中":"执行中"):p.partial?"部分提交":p.plan_accepted?"待领取":later],
        ["结果复核",done,done?"已复核":blocked?"复核受阻":p.execution_submitted?"待复核":p.last_review?"需补测":later],
        ["报告交付",delivered||done&&p.report_archived&&!p.delivery,delivered?"渠道已受理":done?(p.delivery==="unknown"?"投递待查证":p.report_archived?"已归档":"已生成"):later]
      ];
      const note=done?"测试已结束，质量结论与报告投递分别核对。":blocked?"复核未通过，已提交的证据保留，待核实缺口。":p.execution_submitted?"已收到执行结果，等待负责人复核。":p.partial?"已保留提交结果，其他活动继续按各自条件推进。":"按当前任务授权与执行条件推进。";
      return '<ol class="task-steps" aria-label="任务阶段">'+rows.map(([name,ok,label],i)=>{
        const active=!ok&&!stopped&&label!==later;
        const symbol=ok?"✓":blocked&&i===4?"!":i===3&&p.execution_submitted?"→":i+1;
        return '<li tabindex="0" data-stage="'+(ok?"已完成":active?"当前":"未开始")+'"'+(ok&&rows[i+1]?.[1]?' data-connection="complete"':'')+'><span class="task-step-marker">'+symbol+'</span><strong>'+name+'</strong><small>'+esc(label)+'</small></li>'
      }).join("")+'</ol><p>'+esc(note)+'</p><details><summary>执行与证据</summary>'+terms([["任务 UUID",detail.projection?.public_id||"—"],["委派",p.work],["最近尝试",p.last_attempt||"暂无"],["报告交付",rows[5][2]]])+'</details>';
    }
    if (progress.kind==="demand") {
      return taskTimeline(demandSteps(progress),demandProgressNotes[progress.state]);
    }
    const worker=task.role_id==="test-worker";
    const executionDone=Boolean(progress.execution_submitted);
    const executionName=({"test-leader":"规划执行","test-auditor":"审核执行","test-repeator":"重测执行",
      "test-asset":"资产执行"})[task.role_id] || "执行";
    const steps=worker ? [[executionName,executionDone],
      ...(review?.auditor_task_id?[["独立审核",Boolean(progress.review_approved)]]:[]),
      ...(progress.report_archived?[["归档",true]]:[])] :
      [[executionName,executionDone]];
    const firstIncomplete=steps.findIndex(([,done])=>!done);
    const returning=progress.acceptance_returned || progress.review_state==="rework_requested";
    const waiting=detail.transfer || ["stop_pending","stopped","manual"].includes(detail.execution_state) ||
      task.status==="blocked";
    const obsMap={login_required:"需登录（已提交观测）",read_only_partial:"只读部分观测（已提交）",task_list_not_visible:"目标列表不可见（已提交）"};
    const obsNote=detail.projection?.observation_reason?obsMap[detail.projection.observation_reason]||"已提交观测 · 质量待核实":
      (progress.execution_submitted && !["passed","failed"].includes(progress.execution_outcome)?"已提交 · 质量待核实":"");
    const note=returning?"返工":waiting?"等待处理":
      firstIncomplete===0 ? (({received:"待开始",ready:"待领取"})[task.status] || "") :
      firstIncomplete===1 && progress.review_state==="review_pending" ? "等待独立核验" : obsNote;
    const timeline=taskTimeline(steps,note);
    if (waiting || returning) {
      const reason = review?.acceptance_resolution?.note || review?.review_note || detail.blocked_reason ||
        detail.execution_blockers?.map(tr).join("、") || (returning?"需按退回意见补证":
          detail.transfer?"转入迭代待确认":tr(detail.execution_state));
      const owner = review?.acceptance_resolution?.actor_id || detail.control_owner || "待责任人认领";
      const next = returning ? (review?.rework_task_id ? "打开返工任务" : "按退回意见补齐证据") :
        detail.transfer ? "核对停跑回执和副作用，再确认转入" : "核对停跑、阻塞原因及恢复条件";
      return timeline+'<div class="alert alert-warning" role="status">'+terms([["等待或退回原因",reason],["责任人",owner],["下一步",next]])+'</div>';
    }
    return timeline;
  }

  function buildEvidence(item,target) {
    const builds=item.observed_builds || [];
    const values=[...new Set(builds.map(proof=>typeof proof==="string"?proof:proof.build).filter(Boolean))];
    if(!values.length && item.attempt?.role_id==="test-auditor") {
      return '<span class="text-secondary">独立复核来源见审核证据</span>';
    }
    if(!values.length) return '<span class="text-warning">缺少可核验的实际构建证据</span>';
    const match=values.length>1 ? "证据之间不一致" : !target ? "缺冻结目标" : values[0]===target ? "与目标一致" : "与目标不同";
    return '<span class="task-number">'+esc(values.join("、"))+'</span><div class="small text-secondary">已校验尝试证据 · '+match+'</div>';
  }

  function taskReviewHistory(reviews) {
    const decisions=reviews.flatMap(review=>{
      const resolution=review.acceptance_resolution;
      const rows=[];
      if(review.reviewed_at&&review.decision) rows.push(["历史审核决定","#"+review.id,null,review.reviewed_at,tr(review.decision)]);
      if(resolution) rows.push(["历史验收决定","#"+review.id,resolution.actor_id,resolution.decided_at,tr(resolution.decision)]);
      else if(review.accepted_at&&review.acceptance_note) rows.push(["历史验收记录","#"+review.id,null,review.accepted_at,"已记录"]);
      return rows;
    });
    if(!decisions.length) return "";
    return '<h3 class="h6 mt-3">历史办理记录</h3>'+table(["动作","审核","主体","时间","结果"],
      decisions.map(([name,id,actor,at,result])=>[esc(name),esc(id),esc(actor||"未提供"),esc(timestamp(at)),esc(result)]));
  }

  function taskReviewReportLink(review,archiveReadable) {
    if(review.status==="archived" && archiveReadable) return btn("查看单项归档","platform_direct_report",review.id);
    if(["awaiting_acceptance","rework_requested"].includes(review.status)) {
      return btn("查看已有报告","platform_direct_accept",review.id);
    }
    return "";
  }

  function displayDirect() {
    $("#direct-records")?.remove();
    const task = scopedTask();
    if (!task || directDetail?.task?.id !== task.id || route() !== "task" || projectsTaskScopeMismatch(task)) return;
    if (task.attribution_pending) {
      $("#direct-header").innerHTML=workspaceTaskHeader(task,label(taskState(task)),"核对旧项目与工作空间的对应依据")+
        panel("归属待映射",terms([["原项目",task.legacy_project_id || "未登记"]])+
          '<a class="btn btn-outline-secondary" href="#unmapped">返回待映射任务</a>');
      return;
    }
    const {attempts,baselines,reviews,transfer,execution_state,deliveries=[]} = directDetail;
    const latest = reviews.at(-1);
    const archiveReadable=canDirect("workspace.report.archived.read")||canDirect("report_snapshot.read");
    const reviewAction=latest?taskReviewReportLink(latest,archiveReadable):"";
    const existingReviewAction=latest?.status==="review_pending"&&directDetail.auditor_submitted&&canDirect("task.review.decide")?
      btn("登记已有审核结论","platform_direct_decide",latest.id):"";
    const controlAction={running:"pause",stopped:"take_over",manual:"hand_back"}[directDetail.control?.state];
    const group=directDetail.progress?.kind==="demand" ? directDetail.progress : null;
    const groupReport=group?.plan_accepted||group?.report_archived?
      btn(group.report_archived?"查看整单归档":"查看已有整单报告","platform_group_acceptance",task.id):"";
    const control=taskControlDto(directDetail)??taskControlDto(task);
    const actions = [
      taskControlButtons(task.id,control),
      directDetail.control?.attempt && controlAction && canScopedControl(controlAction) ?
        btn({pause:"暂停执行",take_over:"接管任务",hand_back:"交还执行"}[controlAction],"platform_scope_control",
          controlAction,true,controlAction==="hand_back"&&Boolean(directDetail.control.recovery_blockers.length)) : "",
      task.status === "received" && ["test-worker","test-auditor"].includes(task.role_id) && !transfer && canDirect("task.release") ?
        btn("冻结并放行","platform_direct_release",task.id,true) : "",
      task.project_id == null && task.role_id === "test-worker" && task.status !== "submitted" && !transfer &&
      canDirect("task.transfer_out") ? btn("转入迭代","platform_direct_transfer",task.id) : "",
      transfer ? btn("确认转入","platform_direct_complete",task.id,false,
        Boolean(transfer.attempt_id) && !["stopped","manual"].includes(execution_state)) : "",
      task.status === "submitted" && task.role_id === "test-worker" && !reviews.length && canDirect("task.review.create") ?
        btn("发起独立审核","platform_direct_review",task.id) : "",
    ].join(" ");
    const node = document.createElement("div");
    node.id="direct-records";
    node.className="stack workbench-task-records";
    const stage = directStage(task,latest,directDetail);
    const [phase,pending]=taskHeaderProgress(task,latest,directDetail);
    const auditWait = latest?.status==="review_pending" && !directDetail.auditor_submitted ?
      '<p class="text-secondary mb-2">责任角色：Auditor · 下一步：提交独立审核证据</p>' : "";
    const fromOperations = operationsReturn(), fromSummary=summaryReturn(), fromTodo=summaryTodoReturn(task);
    const returnTo=(target,label)=>'<a class="btn btn-outline-secondary btn-sm" href="'+esc(target.href)+'">'+esc(label)+'</a>';
    const workbenchReturn=projectReturnTarget(workbenchReturnParam,"#project-workbench",{workspace_id:task.workspace_id,id:task.project_id??null})||
      observationTaskReturn(task);
    const sourceLink=workbenchReturn?returnTo(workbenchReturn,"返回原智能体视图"):fromOperations?returnTo(fromOperations,"返回运行监督原记录"):
      fromSummary?returnTo(fromSummary,"返回原日期执行明细"):fromTodo?returnTo(fromTodo,"返回原待办"):
      projectTaskBack()||conversationTaskReturn()||"";
    const waitingMessage=directDetail.plan_item_wait ?
      '<p class="text-secondary mb-2">等待原因：'+esc(todoReason[directDetail.plan_item_wait]||"待核实")+
      '。下一步：测试负责人核对放行依据。</p>' : "";
    const goal=taskDisplayTitle(task.objective);
    const rawGoal=goal!==task.objective||task.objective.length>280?
      '<details class="task-origin"><summary>查看原始提测内容</summary><p>'+esc(task.objective)+'</p></details>':"";
    const readableGoal=goal===task.objective&&goal.length>280?goal.slice(0,280)+"…":goal;
    const scope=[task.workspace_id,task.project_id].filter(Boolean).join(" / ");
    const controlStatus=control?.resume_pending?taskControlStates.resume_pending:control?.state==="active"?null:taskControlStates[control?.state]||projectBoardStates[control?.board_status];
    const completed=taskState(task)==="case_completed";
    const controlPending=completed?null:control?.exit_pending===true?"退出待确认":controlStatus||task.leader_phase?null:pending;
    const proj=directDetail.projection||task;
    const displayCode=proj.display_code||("#"+task.id);
    const originIntake=directDetail.origin_intake;
    const originIntakeActions=originIntake?.public_id
      ? '<button type="button" class="btn btn-outline-secondary btn-sm" data-action="platform_copy_uuid" data-value="'+esc(originIntake.public_id)+'">复制受理 UUID</button>'
      : "";
    const originIntakePanel=originIntake?panel("受理来源与原会话（"+(originIntake.display_code||("REQ-"+originIntake.case_id))+"）",
      terms([
        ["受理单号",originIntake.display_code||("REQ-"+originIntake.case_id)],
        ["受理标题",originIntake.title||"—"],
        ["建单前/后原会话",(originIntake.messages?.length||0)+" 条"]
      ])+
      (originIntake.materials?.length?'<div class="task-table-compact mt-3">'+listing(["版本","目标构建","测试范围","来源引用"],originIntake.materials.map(m=>[
        '<span class="col-nowrap">v'+esc(m.version)+'</span>',
        '<span class="col-nowrap">'+esc(m.target_build||"—")+'</span>',
        esc(m.test_scope||"—"),
        '<span class="col-nowrap">'+esc(m.source_ref||"—")+'</span>'
      ]),"暂无补料记录")+'</div>':"")+
      (originIntake.messages?.length
        ? '<details class="task-fold-table mt-3"'+(originIntake.messages.length<=2?" open":"")+'><summary>查看原会话记录（'+originIntake.messages.length+' 条）</summary><div class="task-table-compact task-table-scroll mt-2">'+
          listing(["阶段","方向","发送方","内容","时间"],originIntake.messages.map(m=>[
            '<span class="badge col-nowrap '+(m.phase==="pre_task"?"bg-info-lt":"bg-secondary-lt")+'">'+(m.phase==="pre_task"?"建单前":"建单后")+'</span>',
            '<span class="col-nowrap">'+(m.direction==="inbound"?"入站":"出站")+'</span>',
            '<span class="col-nowrap">'+esc(m.sender||"未确认")+'</span>',
            esc(m.body??"正文未取得"),
            '<span class="col-time">'+esc(timestamp(m.recorded_at)||"—")+'</span>'
          ]),"暂无可见原会话消息")+'</div></details>'
        : '<p class="text-secondary small mt-2 mb-0">当前权限下暂无可读原会话消息。</p>'),
      originIntakeActions
    ):"";
    const qualityLabels={passed:"通过",failed:"未通过",unverified:"待核实",not_executed:"未执行"};
    const observationLabels={login_required:"需登录（被登录页拦截）",read_only_partial:"只读部分观测",task_list_not_visible:"目标列表不可见"};
    const unifiedStatusLabel=proj.effective_status_label||(completed?"已结案":controlStatus||leaderStage(task)||phase);
    const progAct=proj.progress_activity;
    const progSummary=progAct && ["in_progress","pending_dispatch"].includes(proj.effective_status)
      ? (progAct.stalled
          ? "疑似停滞 · 已无进展 "+todoElapsed(progAct.last_activity_at, Math.floor(Date.now()/1000))+"（"+(progAct.stage_label||"无进展")+"）"
          : (progAct.stage_label||"推进中")+(progAct.last_activity_at?" · 最近进展 "+todoElapsed(progAct.last_activity_at, Math.floor(Date.now()/1000))+"前":""))
      : "";
    const unifiedPending=proj.action_badge?.label||progSummary||controlPending;
    const parentLinkHtml=proj.parent_task?rowLink(proj.parent_task.id,proj.parent_task.display_code+"（"+proj.parent_task.effective_status_label+"）"):"";
    const extAlerts=(directDetail.external_inspector_alerts||[]);
    const extAlertsPanel=extAlerts.length ? panel("外部监督告警（"+extAlerts.length+"）",
      extAlerts.map(al=>{
        const cls=al.severity==="critical"?"alert-danger":"alert-warning";
        const actBtn=al.recommended_action==="reconcile_offline_exit"&&proj.offline_reconcile_available
          ? ' <button type="button" class="btn btn-sm btn-danger ms-2" data-action="platform_reconcile_offline_exit" data-value="'+esc(JSON.stringify({task_id:task.id,version:control?.version??0}))+'">确认原节点已下线并核销</button>'
          : (al.recommended_action==="view_execution_nodes" ? ' '+btn("查看执行机","platform_execution_nodes","") : "");
        return '<div class="alert '+cls+' py-2 px-3 mb-2 small d-flex justify-content-between align-items-center"><span>'+esc(al.title)+'</span><span>'+actBtn+'</span></div>';
      }).join("")
    ) : "";
    const offlineReconcilePanel=(!extAlerts.some(al=>al.recommended_action==="reconcile_offline_exit") && proj.offline_reconcile_available)
      ? panel("离线节点退出核销",
          '<div class="alert alert-warning py-2 px-3 mb-2 small">原负责节点（'+esc(proj.owner?.label||"未知节点")+'）当前已离线或吊销，任务停留在「退出待确认」。如已确认原节点无在途进程，可执行受控核销以释放占位并收敛状态（不伪造退出回执）。</div>'+
          '<button type="button" class="btn btn-sm btn-danger" data-action="platform_reconcile_offline_exit" data-value="'+esc(JSON.stringify({task_id:task.id,version:control?.version??0}))+'">确认原节点已下线并核销</button>')
      : "";
    const assistsList=directDetail.runtime_assists||[];
    const assistBanner=window.__specusAssistFeedback?.[String(task.id)]
      ? '<div class="alert alert-success py-2 px-3 mb-2 small" role="status">'+esc(window.__specusAssistFeedback[String(task.id)])+'</div>'
      : "";
    const assistStateLabels={pending:"待处理",in_progress:"待本机登录",verifying:"验证中",interrupted:"协作中断·待恢复",resolved:"已提交·待继续",resumed:"已继续执行",closed:"已关闭"};
    const assistModeLabels={existing_identity:"已选账号",temporary_credential:"临时账号",manual_takeover:"本机手动登录",provide_material:"已补齐材料",provide_decision:"已提交澄清",skip:"已跳过",skipped:"已跳过"};
    const assistPanel=(assistsList.length || ["awaiting_assist","awaiting_material"].includes(proj.action_badge?.code)) ? panel("登录协助与任务恢复",
      assistBanner+
      (assistsList.length ? '<div class="task-table-compact">'+listing(["状态","目标站点","方式/账号","说明","更新时间","操作"],assistsList.map(a=>{
        const open=!["closed","resumed"].includes(a.state);
        const payload=v=>esc(JSON.stringify({id:a.id,version:a.version,task_id:task.id,workspace_id:task.workspace_id,project_id:task.project_id,target_origin:a.target_origin,mode:v}));
        const ops=open ? '<div class="cluster">'+
          (a.kind==="login" ? (
            '<button type="button" class="btn btn-sm btn-primary" data-action="platform_assist_resolve" data-value="'+payload("account_unified")+'">提供账号并继续</button>'+
            '<button type="button" class="btn btn-sm btn-outline-primary" data-action="platform_assist_resolve" data-value="'+payload("manual_takeover")+'">本机手动登录</button>'
          ) : (
            '<button type="button" class="btn btn-sm btn-primary" data-action="platform_assist_resolve" data-value="'+payload(a.kind==="material"?"provide_material":"provide_decision")+'">补充并继续</button>'
          ))+
          '<button type="button" class="btn btn-sm btn-outline-secondary" data-action="platform_assist_resolve" data-value="'+payload("skip")+'">跳过此项</button>'+
        '</div>' : '<span class="col-nowrap text-secondary small">已完成</span>';
        const badgeCls=a.state==="interrupted"?"bg-danger-lt":(open?"bg-warning-lt":"bg-success-lt");
        const stateText=a.state==="resolved"&&a.resumed_work_generation
          ? "已唤醒第 "+a.resumed_work_generation+" 代"
          : (assistStateLabels[a.state]||a.state);
        return [
          '<span class="badge col-nowrap '+badgeCls+'">'+esc(stateText)+'</span>',
          '<span class="col-code">'+esc(a.target_origin||a.target_url||"—")+'</span>',
          '<span class="col-nowrap">'+esc((assistModeLabels[a.resolution_mode]||"待选择")+(a.identity_alias?" · "+a.identity_alias+(a.identity_username_masked?" ("+a.identity_username_masked+")":""):""))+'</span>',
          esc(a.verification_summary||a.closed_reason||a.affected_summary||"—"),
          '<span class="col-time">'+esc(timestamp(a.updated_at)||"—")+'</span>',
          ops
        ];
      }),"暂无协助记录")+'</div>' :
      '<p class="mb-2">当前任务访问目标页面时需要登录。点击下方按钮即可直接提供账号或选择本机手动登录以继续执行（密码经本机加密保管，绝不进入模型或聊天）。</p>'+
      '<div class="cluster"><button type="button" class="btn btn-sm btn-primary" data-action="platform_assist_open" data-value="'+esc(JSON.stringify({task_id:task.id,workspace_id:task.workspace_id}))+'">立即处理登录协助</button>'+
      '<button type="button" class="btn btn-sm btn-outline-secondary" data-action="platform_test_identities" data-value="">高级：管理测试账号库</button></div>')
    ) : "";
    const subtasksList=directDetail.subtasks||[];
    const subtasksPanel=subtasksList.length?panel("子任务与执行活动（"+subtasksList.length+"）",
      '<div class="task-table-compact">'+listing(["子任务","状态","质量结论","观测说明","创建时间","操作"],subtasksList.map(st=>[
        '<strong class="col-code">'+esc(st.display_code||("#"+st.id))+'</strong> · '+esc(st.title||"—"),
        '<span class="badge col-nowrap bg-secondary-lt">'+esc(st.effective_status_label||st.status)+'</span>',
        '<span class="col-nowrap">'+esc(qualityLabels[st.quality_verdict]||"待核实")+'</span>',
        esc(observationLabels[st.observation_reason]||"—"),
        '<span class="col-time">'+esc(timestamp(st.created_at)||"—")+'</span>',
        '<span class="col-nowrap">'+rowLink(st.id,"查看")+'</span>'
      ]),"暂无挂接子任务")+'</div>'):"";
    const taskLogsList=directDetail.task_logs||[];
    const logStatusCls={success:"bg-success-lt",danger:"bg-danger-lt",warning:"bg-warning-lt",info:"bg-info-lt",neutral:"bg-secondary-lt"};
    const taskLogsPanel=panel("任务执行与协作日志（"+taskLogsList.length+"）",
      taskLogsList.length
        ? '<div class="task-table-compact task-table-scroll">'+listing(["时间","角色","事件","关联任务","详情说明"],taskLogsList.map(ev=>[
            '<span class="col-time">'+esc(timestamp(ev.ts)||"—")+'</span>',
            '<span class="badge col-nowrap '+(logStatusCls[ev.status]||"bg-secondary-lt")+'">'+esc(ev.role||"系统")+'</span>',
            '<strong class="col-event">'+esc(ev.title||"—")+'</strong>',
            '<span class="col-code">'+esc(ev.task_code||"—")+'</span>',
            esc(ev.detail||"—")
          ]),"暂无日志记录")+'</div>'
        : '<p class="text-secondary small mb-0">当前任务暂无协作或执行过程日志。</p>');
    const collabLinks=projectTaskCollaboration(task,directDetail);
    const contentHeaderActions=(parentLinkHtml?parentLinkHtml:"")+collabLinks;
    $("#direct-header").innerHTML = workspaceTaskHeader(
      {...task,objective:(proj.title||readableGoal),status:controlStatus??taskState(task)},
      displayCode+" · "+unifiedStatusLabel,unifiedPending,actions+
      (proj.public_id?'<button type="button" class="btn btn-outline-secondary btn-sm" data-action="platform_copy_uuid" data-value="'+esc(proj.public_id)+'">复制任务UUID</button> ':"")+
      runtimeSourceLinks(directDetail.runtime_authorization_requests)+btn("刷新","refresh",task.id),
      sourceLink?'<div class="task-detail-navigation">'+sourceLink+'</div>':"")+
      taskControlNotice(control,true)+
      panel("任务进度",stage+waitingMessage+auditWait)+
      extAlertsPanel+
      offlineReconcilePanel+
      assistPanel+
      panel("任务内容与用例",terms([["任务编号",displayCode],["任务目标",readableGoal],["负责人",proj.owner?.label||"待分派"],["范围",scope]])+rawGoal+
        '<div id="task-detail-content">'+taskContentBody(task,directDetail.pageContent?.content)+'</div>',contentHeaderActions)+
      subtasksPanel+
      taskLogsPanel+
      panel("测试结果与产物",terms([["质量结论",qualityLabels[proj.quality_verdict]||tr(directDetail.progress?.quality||task.outcome)||"待判定"],
      ...(proj.observation_reason?[["观测说明",observationLabels[proj.observation_reason]||proj.observation_reason]]:[]),
      ["归档状态",directDetail.progress?.kind==="master"&&directDetail.progress.report_archived?"系统自动归档":
        latest?.status==="archived"||group?.report_archived?"已归档":"尚未归档"],
      ["外部同步",deliveries.length?label(deliveries[0].state):"当前范围无可见回执"]])+
      (reviewAction||existingReviewAction||groupReport?'<div class="cluster mt-2">'+reviewAction+existingReviewAction+groupReport+'</div>':"")+
      '<h3 class="task-subhead mt-3">人工执行产物</h3><div id="task-detail-artifacts">'+taskArtifactsBody(task,directDetail.pageContent?.["manual-artifacts"])+'</div>')+
      originIntakePanel+
      (completed?"":taskControlImpact(control?.impact??{}))+taskControlAttemptResults(control);
    if(!engineeringMode&&workspaceId)showDelegations("task");
    const available = [["attempts","尝试与证据",attempts.length],["reviews","审核与归档",reviews.length],
      ["defects","缺陷",directDetail.defects?.length],["deliveries","交付回执",deliveries.length],
      ["audit","办理记录",directDetail.audit?.length]].filter(([, ,count])=>count);
    const linkedAttempt=new URLSearchParams(location.search).get("attempt");
    const attemptSelected=linkedAttempt && attempts.some(item=>String(item.attempt.id)===linkedAttempt);
    const visibleTab=available.some(([key])=>key===directTab)?directTab:attemptSelected?"attempts":available[0]?.[0];
    const tabs = available.length ? '<nav class="nav nav-tabs" aria-label="任务记录">'+available.map(([key,title])=>
      '<button type="button" class="link nav-link" data-action="platform_direct_section" data-value="'+key+'"'+
      (visibleTab===key?' aria-current="page"':'')+'>'+title+'</button>').join("")+'</nav>' : "";
    const drawerBody=((fromOperations||fromSummary)&&linkedAttempt?(attemptSelected?
      '<p class="text-secondary">已定位到执行尝试 #'+esc(linkedAttempt)+'</p>':
      '<p class="text-secondary">关联尝试 #'+esc(linkedAttempt)+' 当前不可查看。</p>'):"")+
      tabs +
      (attempts.length && visibleTab==="attempts" ? panel("尝试及原证据",listing(["尝试 / 代次","冻结归属","目标构建","实际构建","状态","证据"],attempts.map((item,index) =>
        ['<span class="task-number"'+(String(item.attempt.id)===linkedAttempt?' aria-current="true"':'')+'>'+esc(item.attempt.id + " / " + item.attempt.generation)+'</span>',
         esc((item.scope.delivery_project_id || "工作空间直挂") + " · v" + item.scope.scope_version),
         '<span class="task-number">'+esc(baselines[index] && (baselines[index].target_build + " / " + baselines[index].target_environment))+'</span>',
         buildEvidence(item,baselines[index]?.target_build),
         status(item.attempt.status),
         item.summary_only ? '<span class="text-secondary">原始证据需专项授权</span>' : (item.attempt.evidence || []).map((proof,index,all) => btn(
           (task.role_id === "test-auditor" ? "独立审核证据" : "执行证据") + (all.length > 1 ? " " + (index+1) : ""),
           "platform_direct_evidence",
           JSON.stringify([task.id,item.attempt.id,proof.digest]))).join(" ")]),"没有当前身份获准查看的执行证据。")) : "") +
      (reviews.length && visibleTab==="reviews" ? panel("独立审核与归档",listing(["审核","状态","审核任务","操作"],reviews.map(review =>
        [esc(review.id),status(review.status),rowLink(review.auditor_task_id),
         [review.id!==latest?.id?taskReviewReportLink(review,archiveReadable):"",
          review.rework_task_id?rowLink(review.rework_task_id,"查看返工任务"):""].filter(Boolean).join(" ")]),
         "暂无当前身份可见的审核记录。")+taskReviewHistory(reviews)) : "")+
      (visibleTab==="defects" ? panel("缺陷",table(["缺陷","状态"],directDetail.defects.map(item=>[
        esc(item.external_id || item.id),status(item.status)
      ]))) : "")+(visibleTab==="deliveries" ? panel("交付回执",table(["渠道","状态","回执","时间"],deliveries.map(item=>[
        esc(label(item.channel)),status(item.state),esc(item.receipt||"—"),esc(timestamp(item.at))
      ]))) : "")+(visibleTab==="audit" ? panel("办理记录",table(["办理人","动作","时间"],directDetail.audit.map(item=>[
        esc(item.actor_id),esc(item.action),esc(timestamp(item.at))
      ]))) : "")+
      (overview?.membership_authority==="members"?panel("管理",'<div class="cluster">'+
      btn("原始证据访问授权","platform_evidence_duties",String(task.id))+
      btn("业务专项职责","platform_business_duties",String(task.id))+"</div>"):"");
    const drawerSummary='执行与证据抽屉（尝试 '+attempts.length+' · 审核 '+reviews.length+' · 交付 '+deliveries.length+' · 办理 '+(directDetail.audit?.length||0)+'）';
    node.innerHTML='<details class="card task-evidence-drawer"'+(linkedAttempt?' open':'')+'><summary class="card-header" style="cursor:pointer;font-weight:600">'+esc(drawerSummary)+'</summary><div class="card-body stack">'+drawerBody+'</div></details>';
    app.append(node);
    restoreProjectLinkFocus(app);
    renderMasterQuestions();
  }

  let masterQuestions=null;
  let masterQuestionTicket=0;
  const masterQuestionMarkup=new WeakMap();
  const questionStates={awaiting_decision:"等待裁决",expired:"已到期",decided:"决定已登记"};
  const questionId=()=>{
    const value=new URLSearchParams(location.search).get("master_question");
    const number=Number(value);
    return /^[1-9]\d*$/.test(value??"") && Number.isSafeInteger(number)?number:null;
  };
  function masterQuestionUrl(id) {
    const url=new URL(location.href);
    if (id) url.searchParams.set("master_question",String(id));
    else url.searchParams.delete("master_question");
    return url;
  }
  const masterQuestionsEndpoint=task=>"/v1/workbench/master-tasks/"+task+"/questions";
  const masterQuestionsCurrent=state=>masterQuestions===state && route()==="task" && scopedTask()?.id===state.task &&
    accountIdentity?.principal_id===state.actor && questionId()===state.focusedId;
  const masterNotificationStates={
    pending:"待投递",retryable:"已确认未发，可重新办理投递",dispatching:"投递处理中",unknown:"渠道结果待核实",
    channel_accepted:"已获渠道接收回执",failed:"投递失败",unavailable:"原会话投递不可用"
  };
  const masterResumeStates={pending:"待原 Leader 续办",acknowledged:"原 Leader 已确认续办"};
  const masterQuestionStatus=question=>question.question?.kind==="material"?
    masterFact({...questionStates,awaiting_decision:"等待补材料",decided:"材料已登记"},question.state):
    masterFact(questionStates,question.state);
  const masterFollowupAllowed=question=>question?.can_follow_up===true && question.state==="awaiting_decision";
  function masterFollowupMarkup(question) {
    const labels={material:"材料",commitment:"承诺"};
    const rows=(Array.isArray(question.followups)?question.followups:[])
      .filter(row=>row && Object.hasOwn(labels,row.kind))
      .map(row=>[esc(labels[row.kind]),esc(row.content),esc(row.actor),
        row.due_at==null?"—":esc(timestamp(row.due_at)),esc(timestamp(row.recorded_at))]);
    const history=rows.length?'<h3 class="h6">补充记录</h3>'+
      listing(["类型","内容","登记人","跟进期限","登记时间"],rows,"暂无补充记录。","问题补充记录"):"";
    if (!masterFollowupAllowed(question)) return history;
    const material=question.question?.kind==="material"?
      '<form id="master-question-material" class="mb-3"><label class="form-label" for="master-material-body">补充材料</label>'+
      '<textarea class="form-control mb-2" id="master-material-body" name="body" maxlength="4096" required></textarea>'+
      '<button type="submit" class="btn btn-primary">提交材料</button></form>':"";
    return history+material+
      '<form id="master-question-commitment" class="mb-3"><label for="master-commitment-note" class="form-label">跟进承诺</label>'+
      '<textarea class="form-control mb-2" id="master-commitment-note" name="note" maxlength="2048" required></textarea>'+
      '<label class="form-label" for="master-commitment-due">跟进期限</label>'+
      '<input class="form-control mb-2" id="master-commitment-due" name="due_at" type="datetime-local" required>'+
      '<button type="submit" class="btn btn-outline-primary">登记承诺</button></form>';
  }
  function masterQuestionDetail(question) {
    const choices=Array.isArray(question.question?.choices)?question.question.choices:[];
    const stories=Array.isArray(question.question?.affected_story_ids)?question.question.affected_story_ids:[];
    const notification=question.notification;
    const resume=question.resume;
    return '<p>'+esc(question.question?.prompt??"")+'</p>'+
      terms([["问题","#"+question.id],["版本",question.version],["规划代次",question.generation],
        ["状态",masterQuestionStatus(question)],["涉及 Story",stories.join("、")||null],
        ["截止时间",question.expires_at==null?null:timestamp(question.expires_at)],
        ...(notification?[["原会话通知",masterFact(masterNotificationStates,notification.state)],
          ["投递代次",notification.generation],["通知更新时间",notification.updated_at==null?null:timestamp(notification.updated_at)]]:[]),
        ...(question.decision?[["登记决定",question.question?.kind==="material"?"材料已登记":question.decision.choice],
          ["登记时间",timestamp(question.decision.decided_at)]]:[]),
        ...(resume?[["续办",masterFact(masterResumeStates,resume.state)],["续办代次",resume.generation],
          ["续办确认时间",resume.acknowledged_at==null?null:timestamp(resume.acknowledged_at)]]:
          question.decision?[["续办","当前接口未提供续办状态"]]:[])])+
      (question.can_decide===true && question.question?.kind!=="material" && question.state==="awaiting_decision" && choices.length?
        '<form id="master-question-decision"><fieldset class="mb-3"><legend class="form-label">决定</legend>'+
        choices.map((choice,index)=>'<label class="form-check"><input class="form-check-input" type="radio" name="choice" value="'+
          esc(choice)+'" id="master-question-choice-'+index+'" required><span class="form-check-label">'+esc(choice)+'</span></label>').join("")+
        '</fieldset><label for="master-question-basis" class="form-label">裁决依据</label>'+
        '<textarea id="master-question-basis" class="form-control mb-2" name="basis" maxlength="4096" required></textarea>'+
        '<button class="btn btn-primary" type="submit">提交业务裁决</button></form>':"")+masterFollowupMarkup(question);
  }
  function renderMasterQuestions(focus=false) {
    const prior=$("#master-task-questions");
    const state=masterQuestions;
    if (!state || !masterQuestionsCurrent(state) || (state.unavailable&&!state.focusedId) ||
        (!state.focusedId && !state.questions?.length && !state.error)) {
      prior?.remove();
      return;
    }
    const links=(state.questions??[]).map(item=>{
      const stories=Array.isArray(item.question?.affected_story_ids)?item.question.affected_story_ids:[];
      return ['<a id="master-question-link-'+item.id+'" data-master-question-nav href="'+esc(masterQuestionUrl(item.id).href)+'">'+
        esc(item.question?.prompt||("问题 #"+item.id))+'</a>',esc(stories.join("、")||"—"),
        esc(masterQuestionStatus(item)),item.resume?esc(masterFact(masterResumeStates,item.resume.state)):"—",
        item.expires_at?esc(timestamp(item.expires_at)):"—"];
    });
    const title=state.focusedId?"通用问题 #"+state.focusedId:"通用问题";
    const back=state.focusedId?'<a data-master-question-nav class="btn btn-outline-secondary" href="'+
      esc(masterQuestionUrl(null).href)+'">返回问题列表</a>':"";
    const contents=state.focusedId?(state.question?masterQuestionDetail(state.question):
      !state.error?'<p role="status" class="text-secondary">正在读取通用问题…</p>':""):
      listing(["问题","涉及 Story","问题状态","续办","截止时间"],links,"当前任务没有可见的通用问题。","任务通用问题");
    const markup=panel(title,contents+'<p id="master-question-feedback" role="status" tabindex="-1"'+
      (state.error?' class="text-danger"':"")+'>'+esc(state.error??state.receipt??"")+'</p>'+
      '<div class="cluster">'+back+'<button class="btn btn-outline-secondary" type="button" data-master-question-reload>刷新问题</button></div>');
    const node=prior??document.createElement("div");
    node.id="master-task-questions";
    if (masterQuestionMarkup.get(node)!==markup) {
      node.innerHTML=markup;
      masterQuestionMarkup.set(node,markup);
    }
    if (!prior) $("#direct-header")?.after(node);
    if (focus) {
      const heading=node.querySelector("h2");
      heading.tabIndex=-1;
      heading.focus();
    }
  }
  async function loadMasterQuestions(focus=false) {
    const task=scopedTask();
    if (engineeringMode || route()!=="task" || !task || task.attribution_pending || directDetail?.task?.id!==task.id) return;
    const focusedId=questionId();
    const state={task:task.id,actor:accountIdentity?.principal_id,focusedId,questions:[],question:null};
    const ticket=++masterQuestionTicket;
    masterQuestions=state;
    const endpoint=masterQuestionsEndpoint(task.id);
    if (focusedId) renderMasterQuestions();
    try {
      const result=await request(endpoint);
      state.questions=(Array.isArray(result?.items)?result.items:[]).filter(item=>item?.task_id===task.id &&
        Number.isSafeInteger(item.id) && item.id>0);
      if (focusedId) {
        const item=await request(endpoint+"/"+focusedId);
        if (item?.task_id!==task.id || item.id!==focusedId) throw new Error("Unexpected question identity");
        state.question=item;
      }
    } catch(error) {
      state.unavailable=[403,404].includes(error.status);
      state.error=state.unavailable?"当前账号无法查看此问题，或问题已不可用。":
        error.status===409?"问题或任务范围已变化，请返回列表核对当前版本。":"暂时无法读取通用问题，请重试。";
    }
    if (ticket===masterQuestionTicket && masterQuestionsCurrent(state)) renderMasterQuestions(focus);
  }
  app.addEventListener("click",event=>{
    if (event.target.closest("[data-master-question-reload]")) {
      void loadMasterQuestions(true);
      return;
    }
    const link=event.target.closest("[data-master-question-nav]");
    if (!link || event.button!==0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    history.pushState(history.state,"",link.href);
    void loadMasterQuestions(true);
  });
  window.addEventListener("popstate",()=>{
    if (route()==="task" && scopedTask()?.id===Number(new URLSearchParams(location.search).get("task"))) {
      void loadMasterQuestions(true);
    }
  });
  async function submitMasterFollowup(event,form,kind) {
    const state=masterQuestions;
    const item=state?.question;
    if (!item || !masterQuestionsCurrent(state) || state.busy || !masterFollowupAllowed(item) ||
        (kind==="material" && item.question?.kind!=="material")) return;
    const values=new FormData(form);
    const textField=kind==="material"?"body":"note";
    const text=String(values.get(textField)??"").trim();
    const due=Math.floor(new Date(String(values.get("due_at")??"")).getTime()/1000);
    const now=Math.floor(Date.now()/1000);
    const feedback=message=>{
      const node=$("#master-question-feedback");
      if (node) { node.textContent=message; node.focus(); }
    };
    if (!text) { form.elements[textField].focus(); return; }
    if (kind==="commitment" && (!Number.isSafeInteger(due) || due<=now || due>now+30*86400)) {
      feedback("请选择未来 30 天内的跟进期限。");
      return;
    }
    const content=kind==="material"?{kind,body:text}:{kind,note:text,due_at:due};
    const signature=JSON.stringify(content);
    state.followupAttempts??=new Map();
    if (!state.followupAttempts.has(signature)) state.followupAttempts.set(signature,crypto.randomUUID());
    const endpoint=masterQuestionsEndpoint(state.task)+"/"+item.id;
    state.busy=true;
    submitState(event.submitter,true);
    try {
      const receipt=await request(endpoint+"/followups",{expected_version:item.version,expected_digest:item.digest,
        request_key:state.followupAttempts.get(signature),content});
      if (receipt?.kind!==kind || !Number.isSafeInteger(receipt.followup_id) || receipt.followup_id<=0 ||
          receipt.state!==(kind==="material"?"material_supplied":"recorded")) throw new Error("Unexpected followup receipt");
      if (!masterQuestionsCurrent(state)) return;
      state.followupAttempts.delete(signature);
      const message=kind==="material"?"材料已登记。":"承诺已登记为待跟进。";
      state.question={...item,can_follow_up:false};
      state.receipt=message;
      state.error=null;
      try {
        const updated=await request(endpoint);
        if (updated?.id!==item.id || updated.task_id!==state.task) throw new Error("Unexpected question identity");
        if (masterQuestionsCurrent(state)) state.question=updated;
      } catch {
        state.receipt=message+"请刷新查看最新问题。";
      }
      if (masterQuestionsCurrent(state)) {
        renderMasterQuestions();
        feedback(state.receipt);
      }
    } catch(error) {
      if (!masterQuestionsCurrent(state)) return;
      if ([403,404,409].includes(error.status)) {
        state.question={...item,can_follow_up:false};
        state.error="当前权限或问题版本已变化，请刷新后按最新状态办理。";
        renderMasterQuestions();
        feedback(state.error);
      } else {
        submitState(event.submitter,false);
        feedback(error.status===400?"当前内容未获受理，请核对材料或跟进期限。":
          "未取得登记回执。可用原内容重试，或先刷新核对记录。");
      }
    } finally { state.busy=false; }
  }
  app.addEventListener("submit",async event=>{
    const form=event.target;
    if (form.id==="master-question-material" || form.id==="master-question-commitment") {
      event.preventDefault();
      await submitMasterFollowup(event,form,form.id==="master-question-material"?"material":"commitment");
      return;
    }
    if (form.id!=="master-question-decision") return;
    event.preventDefault();
    const state=masterQuestions;
    const item=state?.question;
    if (!item || !masterQuestionsCurrent(state) || state.busy || item.can_decide!==true ||
        item.question?.kind==="material" || item.state!=="awaiting_decision") return;
    const values=new FormData(form);
    const choice=values.get("choice");
    const basis=String(values.get("basis")??"").trim();
    if (!basis) { form.elements.basis.focus(); return; }
    if (!item.question.choices.includes(choice)) return;
    state.busy=true;
    submitState(event.submitter,true);
    try {
      const receipt=await request(masterQuestionsEndpoint(state.task)+"/"+item.id,{
        expected_version:item.version,expected_digest:item.digest,choice,basis
      });
      if (receipt?.id!==item.id || receipt.version!==item.version || receipt.state!=="decided") throw new Error("Unexpected decision receipt");
      if (masterQuestionsCurrent(state)) {
        state.question=receipt;
        state.receipt="业务裁决已登记。";
        state.error=null;
        renderMasterQuestions();
        $("#master-question-feedback")?.focus();
      }
    } catch(error) {
      if (masterQuestionsCurrent(state)) {
        if ([403,404,409].includes(error.status)) {
          state.question={...state.question,can_decide:false};
          state.error="当前权限或问题版本已变化，请刷新后按最新状态办理。";
          renderMasterQuestions();
        } else {
          $("#master-question-feedback").textContent="未取得裁决回执，请刷新核对状态，或用原内容重试。";
          submitState(event.submitter,false);
        }
        $("#master-question-feedback")?.focus();
      }
    } finally { state.busy=false; }
  });

  let workbenchReport = null;
  const reportTitle = (kind,archived=false) => (kind==="group"?"整单":"单项")+(archived?"归档报告":"验收报告");
  const reportNote = value => typeof value==="string" && value.trim() ? value : "";
  const reportBlocker = code => ({
    review_evidence_unverified:"原证据未通过核验",
    waiting_review:"等待独立审核",
    rework_requested:"按退回意见补证",
    defect_missing:"失败工作项缺少已登记缺陷",
    defect_regression_missing:"缺少当前构建的修复复测",
    defect_verification_missing:"缺少缺陷复验",
  }[code] || (tr(code) || code || "需核对当前阻断"));
  const reportBuild = info => info.observed_builds?.length ? info.observed_builds.join("、") : "缺少可核验的实际构建";
  const reportQuality = value => value ? tr(value) || value : "未形成结论";
  const reportTitleData = info => reportNote(info.objective) || "未登记任务名称";
  const reportSessionValid = view => view.session===accountIdentity?.principal_id && view.location===location.href;
  function reportPath(view) {
    return view.kind==="group" ? taskScopeRoute(view.id)+"/group-acceptance" :
      "/v1/workbench/workspace-reviews/"+view.id+(view.archived ? "/report" : "/acceptance");
  }
  function reportPublicationBody(view) {
    const state = view.publication;
    if (!state) return "正在读取发布决定…";
    if (state.state==="report_pending") return "当前尚未形成具备版本摘要的报告";
    if (state.state==="forbidden") return "无权查看发布决定";
    if (state.state==="source_unconnected") return "发布来源未接入";
    if (state.state==="not_recorded") return "发布决定未登记";
    if (state.state==="decided") return '<strong>'+esc(state.decision)+'</strong>'+
      (state.basis?'<p class="text-break mt-1 mb-0">依据　'+esc(state.basis)+'</p>':"")+
      (state.decided_at?'<small class="text-secondary">'+esc(timestamp(state.decided_at))+'</small>':"");
    return '<span class="text-warning">发布决定读取失败</span> '+btn("重试读取发布决定","platform_report_publication_retry");
  }
  async function loadReportPublication(view) {
    const ticket=++view.publicationTicket;
    view.publication=null;
    const render=()=>{
      if(workbenchReport===view && reportSessionValid(view) && ticket===view.publicationTicket && $("#report-publication")) {
        $("#report-publication").innerHTML=reportPublicationBody(view);
      }
    };
    render();
    if(view.kind==="group" && (!view.version || !view.digest)) {
      view.publication={state:"report_pending"};
      render();
      return;
    }
    const params=new URLSearchParams();
    if(view.kind==="single") params.set("review_id",String(view.id));
    if(view.version && view.digest) {params.set("report_version",String(view.version));params.set("report_digest",view.digest);}
    let publication;
    try {
      publication=await request(taskScopeRoute(view.task)+"/publication-state"+(params.size?"?"+params:""));
    } catch(error) {
      publication={state:error.status===403?"forbidden":"read_failed"};
    }
    if(ticket!==view.publicationTicket)return;
    view.publication=publication;
    render();
  }
  function reportReceiptsBody(view) {
    if (!view.archived) return "报告尚未归档，暂无该快照回执";
    if (!view.document?.outbox_event_id) return "当前无可核对的本报告批次";
    if (!view.receipts) return "正在读取本报告回执…";
    if (view.receipts.error==="forbidden") return "无权读取本报告回执";
    if (view.receipts.error) return '<span class="text-warning">外部同步读取失败</span> '+
      btn("重试读取外部同步","platform_report_receipts_retry");
    const rows=view.receipts.rows;
    if(!rows.length) return "当前范围无可见的本报告回执";
    return rows.map(item=>'<div>'+esc(label(item.channel))+' · '+esc(label(item.state))+
      (item.receipt?' · '+esc(item.receipt):"")+'</div>').join("");
  }
  async function loadReportReceipts(view) {
    const outbox=view.document?.outbox_event_id;
    if(!view.archived || !view.task || !outbox)return;
    const ticket=++view.receiptTicket;
    const render=()=>{
      if(workbenchReport===view && reportSessionValid(view) && ticket===view.receiptTicket && $("#report-receipts")){
        $("#report-receipts").innerHTML=reportReceiptsBody(view);
      }
    };
    view.receipts=null;
    render();
    let receipts;
    try {
      const detail=await request(taskScopeRoute(view.task)+"/details");
      receipts={rows:(detail.deliveries||[]).filter(row=>row.outbox_event_id===outbox)};
    } catch(error) {
      receipts={error:error.status===403?"forbidden":"failed"};
    }
    if(ticket!==view.receiptTicket)return;
    view.receipts=receipts;
    render();
  }
  function reportRowItems(view) {
    return view.progress.items.map(item=>{
      const info=view.info.items?.find(entry=>entry.item_key===item.item_key)?.report || {};
      const notes=view.progress.blockers.filter(blocker=>blocker.item_key===item.item_key).map(blocker=>reportBlocker(blocker.code));
      const buttonId=JSON.stringify([item.review_id,item.item_key]);
      const cells=[
        '<span class="fw-semibold">'+esc(item.item_key)+'</span><div class="text-secondary">任务 #'+esc(item.current_task_id)+
          (info.objective?' · '+esc(info.objective):"")+'</div>',
        esc(reportQuality(info.quality))+'<div class="text-secondary">'+esc(tr(item.state)||item.state)+'</div>',
        esc(info.target_build||"未登记"),
        esc(reportBuild(info)),
        info.attempt_id?esc("#"+info.attempt_id):"未记录",
        esc([item.waiting_reason,...notes].filter(Boolean).join("、")||"—"),
        '<div class="cluster">'+(item.review_id ? btn("查看单项报告","platform_report_child",buttonId) :
          rowLink(item.current_task_id,"查看工作项")).replace("<button ",'<button data-report-item="'+esc(item.item_key)+'" ')+
          (info.attempt_id?btn("查看执行依据","platform_report_attempt",JSON.stringify([item.current_task_id,info.attempt_id])):"")+'</div>',
      ];
      return cells;
    });
  }
  function reportParentButton(view) {
    return view.parent ? btn("返回整单报告","platform_report_parent") : "";
  }
  function renderReport(view, focusItem) {
    if (workbenchReport!==view || !reportSessionValid(view)) return;
    const {info,progress,kind,document:archive,archived}=view;
    const group=kind==="group";
    const blocked=group ? ["acceptance_blocked","in_progress"].includes(progress.state)
      : Boolean(view.blocker);
    const mode=archived?"archived":blocked?"blocked":"preview";
    const heading=archived?"已归档 · 只读":blocked?"受阻":"预览";
    const returnActions=group?view.progress.returnable_review_ids:undefined;
    const statusText=archived?(info.automatic?"系统自动归档":"已验收归档"):info.returned_note?"已退回":info.group_managed?"随整单办理":blocked?"待处理阻断":"待验收";
    const details=[
      [group?"父任务":"工作项","#"+view.task+" · "+reportTitleData(info)],
      ["真实归属",[info.workspace_id,info.project_id].filter(Boolean).join(" / ")||"原快照未登记"],
      [group?"计划版本":info.automatic?"归档版本":"验收版本",view.version||"未登记"],
      ["质量结论",reportQuality(info.quality)],
      [info.automatic?"归档状态":"验收状态",statusText],
      ["未验证范围",view.unverified?.length?view.unverified.join("、"):"当前报告未登记未验证范围"],
    ];
    if (group) {
      const count=progress.items.filter(item=>item.state==="approved").length;
      details.push(["必需工作项",count+" / "+progress.items.length+" 已就绪"+(info.scope_limited?"（当前可见）":"")]);
    } else {
      details.push(["目标构建",info.target_build||"未登记"],["本次实际构建",reportBuild(info)]);
    }
    const actions=view.canDecide&&!archived&&!view.conflict&&!view.form
      ? (view.canArchive ? btn(group?"确认整单验收":"确认单项验收","platform_report_decision","archive",true):"")+
        ((group ? returnActions?.length : view.canReturn)?btn("退回工作项","platform_report_decision","return"):"") : "";
    const note=info.returned_note||info.review_note;
    const blockingCodes=group?[...new Set(progress.blockers.map(blocker=>blocker.code))]:[view.blocker].filter(Boolean);
    const blockers=blocked?'<div class="alert alert-warning workbench-report-alert" role="status"><strong>验收阻断</strong><div>'+
      esc(blockingCodes.length?blockingCodes.map(reportBlocker).join("、"):"还有必需工作项未就绪")+'</div></div>':"";
    const clarification=note?'<p class="mb-3 text-break"><strong>'+(info.returned_note?"退回意见":"审核意见")+
      '</strong>　'+esc(note)+'</p>':"";
    const conflicts=view.conflict?'<div class="alert alert-warning workbench-report-alert" role="status">'+
      '报告已变化。说明已保留，请刷新后重新核对。 '+btn("刷新报告","platform_report_refresh")+'</div>':"";
    const relevant=group?panel("必需工作项",listing(["工作项","结论和就绪","目标构建","实际构建","尝试","阻断或等待","操作"],
      reportRowItems(view),"当前没有可见工作项。","整单工作项")) :
      panel("工作项依据",terms([["审核记录",info.review_id?"#"+info.review_id:"未登记"],["执行尝试",info.attempt_id?"#"+info.attempt_id:"未记录"],
        ["审核尝试",info.auditor_attempt_id?"#"+info.auditor_attempt_id:"未记录"]])+
        '<div class="cluster">'+(info.attempt_id?btn("查看执行依据","platform_report_attempt",JSON.stringify([view.task,info.attempt_id])):"")+
        (info.auditor_attempt_id && info.auditor_task_id?btn("查看独立审核依据","platform_report_attempt",
          JSON.stringify([info.auditor_task_id,info.auditor_attempt_id])):"")+
        (info.rework_task_id?rowLink(info.rework_task_id,"打开返工任务"):"")+'</div>');
    const associations=panel("关联决定与回执",
      '<dl class="control-grid"><div><dt>验收决定</dt><dd>'+esc(statusText)+'</dd></div>'+
      '<div><dt>发布决定</dt><dd id="report-publication" aria-live="polite">'+reportPublicationBody(view)+'</dd></div>'+
      '<div><dt>外部同步</dt><dd id="report-receipts" aria-live="polite">'+reportReceiptsBody(view)+'</dd></div></dl>');
    const identity=view.digest ? '<details class="workbench-report-digest"><summary>'+(archived?"原快照标识与摘要":"报告版本与摘要")+
      '</summary><code class="text-break">'+esc(view.digest)+'</code></details>' : "";
    const snapshot=archived&&archive?'<details class="workbench-report-digest"><summary>原归档快照</summary>'+jsonView(archive)+'</details>':"";
    const deny=info.scope_limited?empty("仅显示当前可读取的工作项。"):
      archived&&!archive?empty("当前账号无权读取原归档快照。"):"";
    let form="";
    if (view.form) {
      const returning=view.form==="return", reviewIds=returnActions||[];
      const restricted=group&&returning;
      const choices=restricted?reviewIds.map(id=>{
        const item=progress.items.find(row=>row.review_id===id);
        return [id,item?item.item_key+" · 任务 #"+item.current_task_id+" · 审核 #"+id:"审核 #"+id];
      }):[];
      const choose=restricted?scopeSelect("report-return-item","退回工作项",choices,
        choices.some(([id])=>id===view.selectedReview)?view.selectedReview:choices[0]?.[0]):"";
      const field=noteInput(returning?"退回意见":"验收说明").replace("></textarea>",">"+esc(view.noteDraft)+"</textarea>");
      form='<section class="workbench-report-form mb-3"><h3 class="h3">'+(returning?"退回工作项":"确认验收")+'</h3>'+
        inputForm(choose+field,returning?"提交退回":"提交验收").replace('<form>', '<form id="workbench-report-form">')+'</section>';
    }
    if (!view.form&&view.noteDraft) {
      form='<details class="mb-3" open><summary>已保留的说明</summary><pre class="text-break">'+esc(view.noteDraft)+'</pre></details>';
    }
    const body='<article id="workbench-report" data-kind="'+kind+'" data-mode="'+mode+'" data-report-digest="'+esc(view.digest||"")+'">'+
      '<div class="workbench-report-toolbar d-flex align-items-center justify-content-between flex-wrap gap-2 mb-3"><span class="badge '+
      (blocked?"bg-yellow-lt":"bg-blue-lt")+'">'+esc(heading)+'</span><div class="cluster">'+reportParentButton(view)+actions+'</div></div>'+
      conflicts+blockers+taskControlNotice(taskControlDto(info),true)+taskControlImpact(taskControlDto(info)?.impact??{})+
      (view.task?'<div class="cluster">'+btn("查看当前任务执行状态","platform_task_lifecycle_view_report",view.task)+'</div>':"")+'<div class="workbench-report-key mb-3">'+terms(details)+'</div>'+clarification+deny+form+identity+
      '<div class="workbench-report-sections">'+relevant+associations+'</div>'+snapshot+
      '<div class="workbench-report-actions cluster mt-3">'+reportParentButton(view)+close()+'</div></article>';
    dialogContent(reportTitle(kind,archived),body,view.form?{platform:true,operation: (input)=>submitReportDecision(view,input)}:null);
    dialog.classList.add("workbench-report-dialog");
    if (focusItem) {
      [...$("#workbench-report").querySelectorAll("[data-report-item]")]
        .find(node=>node.dataset.reportItem===focusItem)?.focus({preventScroll:false});
    } else if (view.form) {
      $("#dialog-note")?.focus({preventScroll:false});
    }
  }
  async function openWorkbenchReport(kind,id,archived=false,parent=null,previous=null,focusItem=null) {
    const view={kind,id:Number(id),task:kind==="group"?Number(id):previous?.task,archived,parent,
      session:accountIdentity?.principal_id,location:location.href,publicationTicket:0,receiptTicket:0,noteDraft:previous?.noteDraft||"",
      selectedReview:previous?.selectedReview};
    workbenchReport=view;
    const priorReportClass=dialog.classList.contains("workbench-report-dialog");
    dialogContent(reportTitle(kind,archived),empty("正在读取当前报告和授权范围。")+close());
    dialog.classList.add("workbench-report-dialog");
    let payload;
    try {
      payload=await request(reportPath(view));
      if (kind==="single" && !view.archived && payload.status==="archived") {
        view.archived=true;
        payload=await request(reportPath(view));
      }
      if (!reportSessionValid(view) || workbenchReport!==view) return;
      if (kind==="group") {
        view.progress=payload.progress;
        view.info=payload.summary||{};
        view.document=payload.progress.document;
        view.archived=payload.progress.state==="done";
        view.version=payload.progress.plan_version;
        view.digest=payload.progress.report_digest;
        view.canDecide=payload.can_decide;
        view.canArchive=payload.progress.can_archive;
        view.unverified=view.info.unverified_scope;
      } else if (view.archived) {
        view.task=payload.source_task_id;
        view.version=payload.acceptance_version;
        view.digest=payload.report_identity;
        view.document=payload;
        let projection = null;
        try {projection=await request("/v1/workbench/workspace-reviews/"+view.id+"/acceptance");}
        catch(error) {if (![403,404,409].includes(error.status)) throw error;}
        view.info={...(projection?.summary||{}),review_id:view.id,workspace_id:payload.workspace_id??projection?.summary?.workspace_id,
          project_id:payload.project_id??projection?.summary?.project_id,target_build:payload.target_build_id??projection?.summary?.target_build,
          quality:payload.business_outcome,attempt_id:payload.worker?.attempt_id,auditor_task_id:payload.auditor?.task_id,
          auditor_attempt_id:payload.auditor?.attempt_id,review_note:payload.review_note,automatic:payload.decision_source==="system"};
        if(!view.info.observed_builds?.length && view.info.attempt_id) {
          try {
            const detail=await request(taskScopeRoute(view.task)+"/details");
            const worker=detail.attempts?.find(item=>item.attempt.id===view.info.attempt_id);
            view.info.observed_builds=projectRows(worker?.observed_builds).map(proof=>typeof proof==="string"?proof:proof.build).filter(Boolean);
          } catch(error) {if(![403,404].includes(error.status)) throw error;}
        }
        view.unverified=Array.isArray(payload.unverified_scope)?payload.unverified_scope.filter(value=>typeof value==="string"):null;
      } else {
        view.task=payload.summary?.task_id;
        view.info={...(payload.summary||{}),group_managed:payload.group_managed};
        view.version=payload.acceptance_version;
        view.digest=payload.report_identity;
        view.canDecide=payload.can_decide;
        view.canArchive=payload.can_archive;
        view.canReturn=payload.can_return;
        view.blocker=payload.blocker;
        view.unverified=payload.unverified_scope;
      }
      if (previous?.form && view.canDecide && (previous.form==="archive"?view.canArchive:kind==="group"?view.progress.returnable_review_ids.length:view.canReturn)) {
        view.form=previous.form;
      }
      if (parent?.returned && !view.info.returned_note) view.info.returned_note=parent.returned;
      if (!reportSessionValid(view) || workbenchReport!==view) return;
      renderReport(view,focusItem);
      if (view.task) await Promise.all([loadReportPublication(view),loadReportReceipts(view)]);
    } catch(error) {
      if (!reportSessionValid(view) || workbenchReport!==view) return;
      dialogContent(reportTitle(kind,view.archived),'<p class="alert alert-info" role="status">'+
        esc(error.status===403?"当前账号无权查看此报告。":"无法读取报告。"+error.message)+'</p>'+
        '<div class="cluster">'+reportParentButton(view)+close()+'</div>');
      if (priorReportClass) dialog.classList.add("workbench-report-dialog");
    }
  }
  async function submitReportDecision(view,input) {
    if (workbenchReport!==view || !reportSessionValid(view) || view.archived || !view.canDecide) return false;
    const returning=view.form==="return", group=view.kind==="group";
    view.noteDraft=input.get("note")||"";
    if (group && returning) view.selectedReview=Number($("#scope-report-return-item").value);
    if (!view.noteDraft.trim()) throw new Error("请填写办理说明。");
    const selected=group && returning ? view.progress.items.find(row=>row.review_id===view.selectedReview) : null;
    if (group && returning && (!selected || !view.progress.returnable_review_ids.includes(view.selectedReview))) {
      throw new Error("请重新选择服务器允许退回的工作项。");
    }
    const body=group ? {expected_plan_version:view.version,report_digest:view.digest,
      disposition:{kind:view.form,note:view.noteDraft,...(returning?{review_id:view.selectedReview}:{})}} :
      {expected_version:view.version,report_identity:view.digest,decision:view.form,note:view.noteDraft};
    try { await request(reportPath(view),body); }
    catch(error) {
      if(error.status!==409)throw error;
      view.conflict=true;
      renderReport(view);
      $("#workbench-report [data-action='platform_report_refresh']")?.focus();
      return false;
    }
    if (workbenchReport!==view || !reportSessionValid(view)) return false;
    if (returning && selected) {
      await openWorkbenchReport("single",selected.review_id,false,{group:view.id,item:selected.item_key,returned:view.noteDraft});
    } else {
      await openWorkbenchReport(view.kind,view.id,!returning,view.parent);
    }
    await refreshDirect();
    return false;
  }
  async function showReportAttempt(view,task,attempt) {
    const info=await request(taskScopeRoute(task)+"/details");
    if (workbenchReport!==view || !reportSessionValid(view)) return;
    const evidence=info.attempts?.find(item=>item.attempt.id===attempt);
    const index=evidence?info.attempts.indexOf(evidence):-1;
    const title="任务 #"+task+" · 尝试 #"+attempt;
    const auditor=info.task?.role_id==="test-auditor"&&Number(view.info?.auditor_task_id)===Number(task)&&
      Number(view.info?.auditor_attempt_id)===Number(attempt);
    dialogContent("报告依据",terms([["证据来源",title],
      ["目标构建",index>=0?info.baselines?.[index]?.target_build||"未登记":"无可核对记录"],
      ["独立复核来源",auditor?"Worker #"+view.task+" · 尝试 #"+view.info.attempt_id:null],
      ["被复核的 Worker 实际构建",auditor&&view.info.observed_builds?.length?view.info.observed_builds.join("、"):null],
      ["尝试状态",evidence?tr(evidence.attempt.status):"当前账号无可见详情"]])+
      (evidence&&!auditor?buildEvidence(evidence,info.baselines?.[index]?.target_build):"")+
      '<div class="cluster mb-3">'+(evidence?.attempt.evidence||[]).map((proof,i)=>
        btn("打开证据 "+(i+1),"platform_report_attachment",JSON.stringify([task,attempt,proof.digest]))).join("")+'</div>'+
      '<div class="cluster">'+btn("返回报告","platform_report_back")+rowLink(task,"打开工作项")+close()+'</div>');
    dialog.classList.add("workbench-report-dialog");
  }
  dialog.addEventListener("close",()=>{
    if (dialog.open) return;
    workbenchReport=null;
    dialog.classList.remove("workbench-report-dialog");
  });


  async function refreshDirect() {
    const id = scopedTask()?.id;
    if (id) await load(id,false);
    await refreshOverview();
  }

  function accountTable(list,superadmin,permissionsOnly) {
    return listing(["账号","姓名与主体","平台角色","状态","操作"],list.map(account=>{
      const role = account.superadministrator ? "内置超级管理员" : (account.effective_administrator??account.administrator) ? "系统管理员" : "普通用户";
      const manage = !account.superadministrator && (superadmin || !account.administrator);
      const target = JSON.stringify({username:account.username,administrator:account.administrator});
      const actions = permissionsOnly ? [btn("业务授权","platform_account_permission",account.username)] : [
        account.active ? btn(account.activated ? "重置密码" : "重发开通邀请",
          account.activated ? "platform_account_recover" : "platform_account_reinvite",account.username) : "",
        btn(account.active ? "停用" : "启用","platform_account_status",JSON.stringify({username:account.username,active:!account.active})),
        superadmin && overview?.membership_authority!=="members" ? btn(account.administrator ? "撤销管理员" : "设为管理员","platform_account_role",target) : ""
      ];
      const stateClass=permissionsOnly?(account.active?(account.activated?"bg-green-lt":"bg-yellow-lt"):"bg-secondary-lt"):"platform-status";
      const accountName=!engineeringMode&&!permissionsOnly&&accountIdentity?.administrator&&route()==="administration"?
        '<a href="'+esc(channelUserLink(account.username))+'" id="'+esc(channelUserRowId(account.username))+'" aria-label="查看用户详情：'+
          esc(account.username)+'">'+esc(account.username)+'</a>':esc(account.username);
      return [accountName,esc(account.display_name)+'<div class="text-secondary small">'+esc(account.principal_id)+'</div>',
        esc(role),'<span class="badge '+stateClass+'" data-state="'+(account.active?(account.activated?"active":"pending"):"disabled")+'">'+
        esc(account.active ? (account.activated ? "已启用" : "待开通") : "已停用")+'</span>',
        manage ? '<details class="dropdown account-row-menu"><summary class="btn btn-sm btn-outline-secondary dropdown-toggle">更多操作</summary><div class="dropdown-menu dropdown-menu-end show account-row-actions">'+
        actions.join("").replaceAll(/class="btn [^"]+"/g,'class="dropdown-item"')+'</div></details>' : "—"];
    }),accountSearch?"未找到符合搜索条件的账号。":"暂无登记账户。","用户列表");
  }

  function settingsForm(title, description, fields, submit, operation) {
    if (!(accountIdentity?.administrator && route().startsWith("administration"))) {
      platformDialog(title,description,fields,submit,operation);
      return;
    }
    settingsEditor={title,description,fields,submit,operation};
    if (dialog.open) dialog.close();
    display();
    $("#settings-editor input, #settings-editor select")?.focus();
  }
  function settingsFormContent(editor) {
    return '<form id="settings-editor"><div class="card-body">'+
      '<h2 class="card-title mb-2">'+esc(editor.title)+'</h2>'+editor.description+
      '<div class="settings-fields mt-3">'+editor.fields+'</div>'+
      '<p id="settings-error" class="text-danger mt-2" role="status"></p></div>'+
      '<div class="card-footer d-flex justify-content-end gap-2">'+
      btn("取消","platform_cancel_settings")+'<button class="btn btn-primary" type="submit">'+esc(editor.submit)+'</button></div></form>';
  }

  document.addEventListener("click",async event=>{
    if(!event.target.closest("#role-guides")||!workspaceId||!accountIdentity?.superadministrator)return;
    const space=workspaceId, endpoint="/v1/workbench/workspaces/"+encodeURIComponent(space)+"/role-guides";
    const box=document.createElement("dialog");
    box.className="card";box.style.cssText="width:min(630px,94vw);max-height:86vh;padding:24px;overflow:auto;margin:auto";
    box.innerHTML='<header class="d-flex justify-content-between"><h2>智能体模板</h2><button class="btn btn-outline-secondary" type="button">关闭</button></header><p></p><div></div><footer role="status"></footer>';
    const main=box.querySelector("div"),status=box.querySelector("footer");
    box.querySelector("p").textContent=space+" · 新版本只影响后续轮次，已派发的工作保留原版。";
    box.querySelector("button").onclick=()=>box.close();
    const clear=()=>box.close();
    window.addEventListener("hashchange",clear);
    box.onclose=()=>{window.removeEventListener("hashchange",clear);box.remove()};
    document.body.append(box);box.showModal();
    async function load(payload){
      status.textContent=payload?"正在保存…":"正在读取…";
      try{
        const data=await request(endpoint,payload);
        if(!box.open||space!==workspaceId||!accountIdentity?.superadministrator){clear();return}
        main.replaceChildren();
        for(const it of data.items){
          const form=document.createElement("form");
          form.className="my-3";
          form.innerHTML='<h3></h3><p class="form-hint"></p><label class="w-100">角色职责、办理步骤与清单引用<textarea rows="4" class="form-control"></textarea></label><div class="d-flex gap-2 mt-2"><select aria-label="选择历史模板" class="form-select"></select><button class="btn btn-primary text-nowrap">保存新版</button></div>';
          form.querySelector("h3").textContent=(it.role==="master"?"Master":"Tester Leader")+" · "+(it.version?"v"+it.version:"内置");
          form.querySelector("p").textContent=it.git?.commit?it.git.path+" · "+it.git.commit.slice(0,12):"当前空间未匹配通用技能包，项目包以实际委派为准。";
          const field=form.querySelector("textarea"),sel=form.querySelector("select");
          field.value=it.body;sel.add(new Option("当前版本",it.body));
          for(const prev of it.history.slice(1))sel.add(new Option("载入 v"+prev.version,prev.body));
          sel.add(new Option("恢复内置",""));sel.onchange=()=>{field.value=sel.value};
          form.onsubmit=e=>{e.preventDefault();load({role:it.role,body:field.value,expected_version:it.version})};
          main.append(form);
        }
        status.textContent=payload?"已保存，后续轮次生效。":"";
      }catch(e){status.textContent=e.message||"读取失败";if(e.status===403)main.replaceChildren()}
    }
    await load();
  });
  function accountDirectory(permissionsOnly=false) {
    const search='<form id="platform-account-search" class="account-directory-search" role="search"><label class="form-label" for="platform-account-query">姓名、账号或邮箱</label>'+
      '<div class="account-directory-search-controls"><input id="platform-account-query" class="form-control" type="search" name="q" maxlength="160" value="'+esc(accountSearch)+'">'+
      '<button class="btn btn-primary" type="submit">搜索</button>'+
      (accountSearch?btn("清除搜索","platform_account_clear_search"):"")+'</div></form>';
    const directory=administrationAccounts ?
      accountTable(administrationAccounts,accountIdentity?.superadministrator,permissionsOnly) : empty("正在读取账户……");
    return (!permissionsOnly && accountIdentity?.superadministrator && workspaceId?'<button type="button" class="btn btn-outline-secondary mb-3" id="role-guides">智能体模板</button>':'')+search+directory;
  }

  function displayUserAdministration(page,heading,primary) {
    let shell=$("#user-administration");
    if (!shell) {
      const tabs=userTabs.map(([key,label])=>'<a class="list-group-item list-group-item-action" role="tab" id="'+key+
        '-tab" href="#'+key+'" aria-controls="'+key+'-panel">'+label+'</a>').join("");
      const panes=userTabs.map(([key])=>'<div role="tabpanel" id="'+key+'-panel" aria-labelledby="'+key+
        '-tab" tabindex="0" hidden></div>').join("");
      region.innerHTML=heading+'<section id="user-administration" class="card workbench-design-table workbench-directory" data-directory="users" aria-label="用户管理">'+
        '<div class="workbench-directory-toolbar"><div class="workbench-directory-nav" role="tablist" aria-label="用户管理">'+tabs+'</div>'+
        '<a id="legacy-account-permissions" href="#administration-permissions" hidden>业务权限</a></div>'+
        '<div class="workbench-directory-content">'+panes+'</div></section>';
      shell=$("#user-administration");
      const actions=document.createElement("div");
      actions.className="col-auto";
      actions.id="user-administration-actions";
      const headerRow=region.querySelector(".workbench-view-heading .row");
      headerRow.querySelector(".col-auto")?.remove();
      headerRow.append(actions);
    }
    const actions=$("#user-administration-actions");
    if (actions.innerHTML!==primary) actions.innerHTML=primary;
    actions.hidden=!primary;
    $("#legacy-account-permissions").hidden=overview?.role_authority==="roles";
    const focusTab=shell.contains(document.activeElement)&&document.activeElement.matches('[role="tab"]');
    for (const [key] of userTabs) {
      const selected=key===page;
      const tab=$("#"+key+"-tab");
      const pane=$("#"+key+"-panel");
      tab.setAttribute("aria-selected",String(selected));
      tab.tabIndex=selected?0:-1;
      pane.hidden=!selected;
      if (!selected) {
        pane.replaceChildren();
        userPanelMarkup.delete(pane);
        continue;
      }
      const content=settingsEditor?settingsFormContent(settingsEditor):
        key==="administration-admins"?platformAppointmentView():channelUserTarget()?channelUserView():accountDirectory();
      if (userPanelMarkup.get(pane)!==content) {
        pane.innerHTML=content;
        userPanelMarkup.set(pane,content);
      }
      const channelDrawer=pane.querySelector(".channel-identity-drawer");
      if(channelDrawer&&!channelDrawer.open){
        channelDrawer.addEventListener("cancel",event=>{
          event.preventDefault();
          channelDrawer.querySelector('[data-channel-user-action="close-drawer"]').click();
        });
        channelDrawer.showModal();
      }
      if(focusTab && tab!==document.activeElement) tab.focus({preventScroll:true});
    }
    if(page==="administration"&&!channelUserTarget()&&channelUserReturn){
      const opener=document.getElementById(channelUserRowId(channelUserReturn));
      if(opener){channelUserReturn=null;requestAnimationFrame(()=>opener.focus({preventScroll:true}));}
    }
  }

  let channelUser=null, channelUserReturn=null;
  const channelStates={pending:"待核实",active:"已启用",disabled:"已停用",released:"已解除",deleted:"已删除"};
  const channelStatusActions={verify:"核实并启用",enable:"启用",disable:"停用",release:"解除",restore:"恢复绑定",delete:"删除绑定"};
  const channelLabels={workbench:"SPECUS 工作台",dingtalk:"钉钉"};
  const authResults={authenticated:"认证通过",rejected:"认证未通过",failed:"认证未通过",unavailable:"未能完成认证"};
  const accountDetailPath=user=>"/v1/workbench/account-admin/accounts/"+encodeURIComponent(user);
  const channelUserPath=user=>accountDetailPath(user)+"/channel-identities";
  const channelDirectoryPath="/v1/workbench/account-admin/channel-identities/directory";
  const channelUserButton=(label,action,id="",primary=false)=>'<button type="button" class="btn '+(primary?"btn-primary":"btn-outline-secondary")+
    ' btn-sm" data-channel-user-action="'+esc(action)+'" data-binding-id="'+esc(id)+'">'+esc(label)+'</button>';
  function channelUserEditorOpener(state) {
    return [...region.querySelectorAll("[data-channel-user-action]")].find(button=>
      button.dataset.channelUserAction===state.drawerOpener&&button.dataset.bindingId===state.drawerBindingId)||
      region.querySelector('[data-channel-user-action="open-bind"]');
  }
  const channelUserCurrent=state=>channelUser===state&&!state.controller.signal.aborted;
  function syncChannelUser(page) {
    const username=page==="administration"&&accountIdentity?.administrator&&!engineeringMode?channelUserTarget():null;
    const actor=accountIdentity?.principal_id;
    if(username&&channelUser?.username===username&&channelUser.actor===actor) return;
    if(channelUser){
      channelUser.controller.abort();
      if(page==="administration"&&!channelUserTarget()&&channelUser.actor===actor) channelUserReturn=channelUser.username;
      if(dialog.open&&dialog.querySelector("[data-channel-user-dialog], [data-delete-account-dialog]")) dialog.close();
      channelUser=null;
    }
    if(!username||!actor) return;
    const state={actor,username,controller:new AbortController(),loading:true};
    channelUser=state;
    void readChannelUser(state);
  }
  function channelUserProblem(error,action="读取") {
    if(error.status===403||error.status===401) return "当前账号无权"+action+"此用户的渠道身份。";
    if(error.status===404) return "用户或对应的渠道身份入口不可用。";
    if(error.status===409&&(error.code==="duplicate_active_binding"||
      /already has an active binding|must be unlinked before rebinding/.test(error.message||"")))
      return "该渠道账号已有绑定。换绑前请先解除原绑定；原绑定不会被覆盖。若只是停用，请在原记录重新启用。";
    if(error.status===409 && /was never verified/.test(error.message||""))
      return "无法恢复此绑定。记录已变化或从未核实，请刷新后核对。";
    if(error.status===409) return "记录或目录结果已变化，请刷新后重试。";
    if(error.status===400||error.status===422) return "所选账号或填写内容未通过校验，请核对后重试。";
    return "暂未能"+action+"渠道身份，请重试。";
  }
  async function readChannelUser(state,focus="") {
    state.loading=true;
    state.problem="";
    try {
      const signal=state.controller.signal;
      const [identity,account,directory]=await Promise.all([
        request(channelUserPath(state.username),undefined,undefined,signal),
        request(accountDetailPath(state.username),undefined,undefined,signal),
        request(channelDirectoryPath,undefined,undefined,signal).catch(()=>({available:false,organizations:[]}))
      ]);
      if(!channelUserCurrent(state)) return;
      if(account?.username!==state.username||!Array.isArray(identity?.items)||!Array.isArray(directory?.organizations)) throw new Error("invalid channel user projection");
      const canManage=!account.superadministrator&&(accountIdentity?.superadministrator===true||account.administrator===false);
      const operations={pending:["verify","release"],active:["disable","release"],disabled:["verify","release"],
        unlinked:["delete","restore"],deleted:["restore"]};
      state.data={account,can_manage:canManage,directoryAvailable:directory.available===true,
        channels:[{id:"dingtalk",name:"钉钉",can_register:canManage}],
        organizations:directory.organizations.map(item=>({id:item.id,name:item.label,channel:"dingtalk"})),
        items:identity.items.map(item=>({id:item.id,channel:item.channel,state:item.status==="unlinked"?"released":item.status,
          version:item.revision,organization_name:item.organization_label,account_display_name:item.display_name,masked_account:item.account_mask,
          last_authentication:item.last_authentication_result||item.last_authenticated_at!=null?
            {result:item.last_authentication_result,at:item.last_authenticated_at}:null,
          allowed_operations:(operations[item.status]||[]).filter(action=>action!=="restore"||item.can_restore===true)}))};
    } catch(error) {
      if(!channelUserCurrent(state)) return;
      state.data=null;
      state.problem=channelUserProblem(error);
    } finally {
      if(channelUserCurrent(state)){
        state.loading=false;
        display();
        if(focus) (focus==="toggle-deleted"?
          region.querySelector('[data-channel-user-action="toggle-deleted"]'):channelUserEditorOpener(state))?.focus({preventScroll:true});
      }
    }
  }
  function channelAuthText(result) {
    if(result==null) return "暂无认证记录";
    return (authResults[result.result]||"结果未确认")+(Number.isSafeInteger(result.at)?" · "+timestamp(result.at):"");
  }
  function channelUserView() {
    const state=channelUser;
    const returnLink='<a class="btn btn-outline-secondary btn-sm" href="#administration">返回用户列表</a>';
    if(!state?.data) return '<div class="card-body channel-user-detail">'+returnLink+
      (state?.problem?'<p class="alert alert-warning mt-3" role="status">'+esc(state.problem)+'</p>'+
        channelUserButton("重试","retry"):'<p class="mt-3" role="status">正在读取用户详情…</p>')+'</div>';
    const {account,items}=state.data;
    const canRegister=state.data.can_manage===true&&state.data.channels?.some(item=>item.can_register===true);
    const accountState=!account.active?"平台账号已停用":account.activated?"平台账号已启用":"平台账号待开通";
    const deleteButton=accountIdentity?.superadministrator===true&&!account.superadministrator&&
      account.principal_id!==accountIdentity.principal_id?btn("删除用户","platform_account_delete",account.username):"";
    const heading='<header class="channel-user-heading"><h2>'+esc(account.display_name||account.username)+'</h2><div class="cluster">'+
      returnLink+deleteButton+'</div></header>';
    const platformRole=account.superadministrator?"内置超级管理员":account.effective_administrator?"系统管理员":"普通用户";
    const profile='<section aria-label="账号概况"><h3>账号概况</h3>'+terms([
      ["显示姓名",account.display_name||account.username],["平台账号",account.username],["账号状态",accountState],
      ["平台角色",platformRole],["已验证邮箱",account.verified_email||"未设置"],
      ["登记时间",Number.isSafeInteger(account.created_at)?timestamp(account.created_at):"未记录"],
      ["主体 ID",account.principal_id]
    ])+'</section>';
    const hasDeleted=items.some(item=>item.state==="deleted");
    const rows=items.filter(item=>state.showDeleted||item.state!=="deleted").map(item=>{
      const status=channelStates[item.state]||"状态未确认";
      const statusDetail={active:account.active&&account.activated?"当前生效绑定":"仍绑定，平台账号不可用",
        disabled:"仍绑定 · 不参与认证",released:"历史绑定 · 不参与认证",
        deleted:"已从默认列表移除 · 不参与认证",pending:"尚未核实 · 不参与认证"}[item.state];
      const badge=item.state==="active"?"bg-green-lt":item.state==="pending"?"bg-yellow-lt":"bg-secondary-lt";
      const operations=state.data.can_manage===true&&Array.isArray(item.allowed_operations)?item.allowed_operations:[];
      return [esc(channelLabels[item.channel]||item.channel),esc(item.organization_name||"未核实"),
        esc(item.account_display_name||"未登记")+'<div class="form-hint">'+esc(item.masked_account||"")+'</div>',
        '<span class="badge '+badge+'">'+esc(status)+'</span>'+(statusDetail?'<div class="form-hint">'+esc(statusDetail)+'</div>':""),esc(channelAuthText(item.last_authentication)),
        '<div class="cluster">'+operations.filter(action=>Object.hasOwn(channelStatusActions,action)).map(action=>
          channelUserButton(action==="verify"&&item.state==="disabled"?"启用":channelStatusActions[action],action,String(item.id))).join("")+
          channelUserButton("查看历史","history",String(item.id))+'</div>'];
    });
    const catalog=listing(["渠道","组织","账号","绑定状态","最近认证","操作"],rows,"尚未登记渠道身份。","渠道身份");
    const drawer=state.drawer?'<dialog class="channel-identity-drawer" aria-labelledby="channel-drawer-title">'+
      '<header class="channel-user-heading"><div><h3 id="channel-drawer-title">渠道身份</h3><p class="form-hint">'+
      esc(account.display_name||account.username)+'</p></div>'+channelUserButton("关闭","close-drawer")+'</header>'+
      (state.editor?channelUserEditor(state):"")+'</dialog>':"";
    const hasTrustedOrganizations=state.data.organizations.length>0;
    const bindingHint=canRegister&&!hasTrustedOrganizations?
      '<p class="form-hint">当前没有可查询的已核实钉钉账号。可登记待核实资料，核实后才能启用。</p>':"";
    return '<div class="card-body channel-user-detail">'+heading+profile+
      '<section aria-label="渠道身份"><div class="channel-user-heading"><h3>渠道身份</h3><div class="cluster">'+
      (hasDeleted?channelUserButton(state.showDeleted?"隐藏已删除":"显示已删除","toggle-deleted"):"")+
      (canRegister?channelUserButton("绑定渠道身份","open-bind","",true):"")+'</div></div>'+bindingHint+
      (state.message?'<p role="status">'+esc(state.message)+'</p>':"")+catalog+'</section>'+drawer+'</div>';
  }
  function channelUserEditor(state) {
    const edit=state.editor;
    if(edit.restoring){
      const {item}=edit;
      return '<form id="channel-user-editor" class="channel-user-editor"><h4>恢复渠道身份</h4>'+
        terms([["原渠道",channelLabels[item.channel]||item.channel],["原组织",item.organization_name||"未记录"],
          ["原账号",[item.account_display_name,item.masked_account].filter(Boolean).join(" · ")||"未记录"]])+
        '<p class="form-hint">恢复后，此身份可用于核验后续钉钉消息。原操作历史仍可查阅。</p>'+
        '<p role="status" class="text-danger" data-channel-user-error></p><div class="cluster">'+
        channelUserButton("取消","cancel")+'<button type="submit" class="btn btn-primary">恢复渠道身份</button></div></form>';
    }
    const choices=(values,current)=>values.map(item=>'<option value="'+esc(item.id)+'"'+(item.id===current?" selected":"")+'>'+esc(item.name)+'</option>').join("");
    const channels=state.data.channels.filter(item=>item.can_register===true||item.id===edit.channel&&edit.item);
    const organizations=(state.data.organizations||[]).filter(item=>item.channel===edit.channel);
    const manual=edit.mode==="pending";
    const search='<div class="channel-user-fields"><div><label class="form-label" for="channel-user-organization">已接入组织</label>'+
      '<select id="channel-user-organization" name="organization_id" class="form-select" required><option value="">选择组织</option>'+
      choices(organizations,edit.organization)+'</select></div><div><label class="form-label" for="channel-user-query">姓名或钉钉号</label>'+
      '<input id="channel-user-query" name="query" class="form-control" type="search" maxlength="160" autocomplete="off" value="'+esc(edit.query||"")+'"></div>'+
      (organizations.length?channelUserButton("查找可信账号","lookup"):"")+'</div>'+
      (!organizations.length?'<p class="form-hint">'+(state.data.directoryAvailable?"当前渠道没有可查询的已接入组织。":"可信目录暂不可用。")+'</p>':"")+
      '<div data-channel-directory-results></div>';
    const verifyLabel=edit.item?.state==="disabled"?"启用渠道身份":"核实并启用";
    return '<form id="channel-user-editor" class="channel-user-editor"><h4>'+(edit.item?verifyLabel:"新增渠道身份")+'</h4>'+
      (edit.item?.state==="disabled"?'<p class="form-hint">请选择此记录原有的组织和账号。</p>':"")+
      '<div class="channel-user-fields"><div><label class="form-label" for="channel-user-channel">渠道</label>'+
      '<select name="channel" id="channel-user-channel" class="form-select"'+(edit.item?" disabled":"")+'>'+choices(channels,edit.channel)+'</select></div>'+
      (!edit.item?'<div><label class="form-label" for="channel-user-entry-mode">登记方式</label><select name="mode" id="channel-user-entry-mode" class="form-select">'+
        '<option value="trusted"'+(!manual?" selected":"")+'>查找已核实账号</option><option value="pending"'+(manual?" selected":"")+'>手填待核实</option></select></div>':"")+'</div>'+
      (manual?'<div class="channel-user-fields"><div><label for="channel-user-org-hint" class="form-label">组织名称</label>'+
        '<input class="form-control" name="organization_hint" id="channel-user-org-hint" maxlength="160" required value="'+esc(edit.orgHint||"")+'"></div>'+
        '<div><label for="channel-user-display-hint" class="form-label">账号显示名</label>'+
        '<input class="form-control" name="display_hint" id="channel-user-display-hint" maxlength="160" required value="'+esc(edit.displayHint||"")+'"></div>'+
        '<div><label for="channel-user-account-hint" class="form-label">钉钉号（选填）</label>'+
        '<input class="form-control" name="account_hint" id="channel-user-account-hint" maxlength="256" value="'+esc(edit.accountHint||"")+'"></div></div>'+
        '<p class="form-hint">手填记录保存为待核实，取得可信目录结果后可核实并启用。</p>':search)+
      '<p role="status" class="text-danger" data-channel-user-error></p><div class="cluster">'+channelUserButton("取消","cancel")+
      '<button type="submit" class="btn btn-primary btn-sm">'+(edit.item?verifyLabel:"保存")+'</button></div></form>';
  }
  function channelUserFormValues(editor,element) {
    const form=new FormData(element);
    editor.query=String(form.get("query")||"");
    if(form.has("organization_hint")) editor.orgHint=String(form.get("organization_hint")||"");
    if(form.has("display_hint")) editor.displayHint=String(form.get("display_hint")||"");
    if(form.has("account_hint")) editor.accountHint=String(form.get("account_hint")||"");
  }
  function clearChannelUserLookup(state) {
    state.lookup?.abort();
    state.lookup=null;
    if(state.editor) state.editor.results=[];
  }
  function channelUserFormError(message) {
    const control=region.querySelector("[data-channel-user-error]");
    if(control) control.textContent=message;
  }
  async function lookupChannelUser(state,form) {
    const editor=state.editor;
    const data=new FormData(form);
    const org=String(data.get("organization_id")||"");
    const query=String(data.get("query")||"").trim();
    if(!org||!query){channelUserFormError("请选择已接入组织并输入姓名或钉钉号。");return;}
    if(!state.data.organizations?.some(item=>item.channel===editor.channel&&item.id===org)) return;
    clearChannelUserLookup(state);
    const controller=new AbortController();
    state.lookup=controller;
    const target=form.querySelector("[data-channel-directory-results]");
    target.innerHTML='<p role="status">正在查找可信账号…</p>';
    channelUserFormError("");
    const params=new URLSearchParams({organization_id:org,q:query});
    try {
      const data=await request(channelDirectoryPath+"?"+params,undefined,undefined,
        AbortSignal.any([state.controller.signal,controller.signal]));
      if(!channelUserCurrent(state)||state.lookup!==controller||state.editor!==editor||!target.isConnected) return;
      if(data?.available!==true||!Array.isArray(data.accounts)) throw new Error("invalid directory result");
      editor.resultOrganization=org;
      editor.results=data.accounts.filter(item=>typeof item.directory_key==="string"&&item.directory_key);
      target.innerHTML=editor.results.length?
        '<fieldset class="channel-directory-results"><legend>选择已核实的渠道账号</legend>'+editor.results.map((item,index)=>
          '<label class="form-check"><input class="form-check-input" type="radio" name="directory_choice" value="'+index+'">'+
          '<span class="form-check-label">'+esc(item.display_name||"未提供姓名")+(item.account_mask?' · '+esc(item.account_mask):"")+'</span></label>').join("")+'</fieldset>':
        '<p role="status">该组织未找到匹配的已核实账号。</p>';
    } catch(error) {
      if(channelUserCurrent(state)&&state.lookup===controller&&target.isConnected)
        target.innerHTML='<p class="text-danger" role="status">'+esc(error.status===403?
          "当前组织或目录不可查询。":"可信目录暂不可用，请重试。")+'</p>';
    }
  }
  function channelUserDialog(state,title,content) {
    dialogContent(title,'<div data-channel-user-dialog>'+content+'</div>');
    const token=Symbol();
    state.dialogToken=token;
    dialog.addEventListener("close",()=>{if(state.dialogToken===token) state.dialogToken=null;},{once:true});
    return token;
  }
  async function channelUserHistory(state,id) {
    const token=channelUserDialog(state,"渠道身份操作历史",'<p role="status">正在读取历史…</p>'+close());
    const apply=html=>{
      if(channelUserCurrent(state)&&dialog.open&&dialog.querySelector("[data-channel-user-dialog]")&&state.dialogToken===token)
        dialogContent("渠道身份操作历史",'<div data-channel-user-dialog>'+html+close()+'</div>');
    };
    try {
      const detail=await request(channelUserPath(state.username)+"/"+encodeURIComponent(id)+"/history",undefined,undefined,state.controller.signal);
      if(!Array.isArray(detail?.items)) throw new Error("invalid identity history");
      const historyAction={pending:"登记待核实",active:"启用或核实",disabled:"停用",unlinked:"解除"};
      apply(listing(["操作","办理人","时间","状态"],detail.items.map(event=>[
        esc(event.status==="active"&&event.revision===1?"新增受信绑定":historyAction[event.status]||"其他操作"),esc(event.actor_id||"未记录"),
        esc(Number.isSafeInteger(event.recorded_at)?timestamp(event.recorded_at):"未记录"),esc(channelStates[event.status==="unlinked"?"released":event.status]||"未记录")
      ]),"暂无操作历史。","渠道身份操作历史"));
    } catch(error) {apply('<p class="alert alert-warning" role="status">'+esc(channelUserProblem(error,"读取操作历史"))+'</p>');}
  }
  async function mutateChannelUser(state,body,form) {
    if(!channelUserCurrent(state)||state.writing||state.data?.can_manage!==true) return;
    state.writing=true;
    const controls=form?[...form.querySelectorAll("button,input,select")].filter(control=>!control.disabled):[];
    for(const control of controls) control.disabled=true;
    try {
      await request(channelUserPath(state.username),body,undefined,state.controller.signal);
      if(!channelUserCurrent(state)) return;
      clearChannelUserLookup(state);
      state.editor=null;
      state.drawer=false;
      state.message=({add_pending:"已保存待核实记录。",bind_verified:"渠道身份已绑定。",verify:"渠道身份已启用。",
        restore:"已恢复原渠道绑定。",delete:"已删除渠道绑定，历史仍可查。",
        disable:"渠道身份已停用。",unlink:"渠道身份已解除。"})[body.operation]||"操作已完成。";
      await readChannelUser(state,body.operation==="delete"?"toggle-deleted":state.drawerOpener||"open-bind");
    } catch(error) {
      if(!channelUserCurrent(state)) return;
      const message=channelUserProblem(error,"保存");
      if(form) channelUserFormError(message);
      else {state.message=message;display();}
    } finally {
      state.writing=false;
      for(const control of controls) control.disabled=false;
    }
  }
  region.addEventListener("click",event=>{
    const button=event.target.closest("[data-channel-user-action]");
    const state=channelUser;
    if(!button||!state||state.writing) return;
    const action=button.dataset.channelUserAction;
    if(action==="toggle-deleted"){
      state.showDeleted=!state.showDeleted;
      display();
      region.querySelector('[data-channel-user-action="toggle-deleted"]')?.focus();
      return;
    }
    if(action==="close-drawer"){
      clearChannelUserLookup(state);
      state.editor=null;
      state.drawer=false;
      display();
      channelUserEditorOpener(state)?.focus();
      return;
    }
    if(action==="retry"){void readChannelUser(state);return;}
    if(action==="history"){void channelUserHistory(state,button.dataset.bindingId);return;}
    if(state.data?.can_manage!==true) return;
    const item=state.data.items.find(item=>String(item.id)===button.dataset.bindingId);
    if(action==="verify"||action==="restore"||action==="open-bind"){
      const first=state.data.channels?.find(item=>item.can_register===true);
      if(action==="open-bind"?!first:!item?.allowed_operations?.includes(action)) return;
      clearChannelUserLookup(state);
      state.drawer=true;
      state.drawerOpener=action;
      state.drawerBindingId=button.dataset.bindingId;
      const mode=action==="open-bind"&&!state.data.organizations.some(org=>org.channel===first.id)?"pending":"trusted";
      state.editor={channel:item?.channel||first.id,mode,item,organization:"",results:[],restoring:action==="restore"};
      state.message="";
      display();
      region.querySelector(action==="restore"?'#channel-user-editor [data-channel-user-action="cancel"]':
        "#channel-user-editor select:not([disabled])")?.focus();
      return;
    }
    if(action==="cancel"){
      clearChannelUserLookup(state);
      state.editor=null;
      state.drawer=false;
      display();
      channelUserEditorOpener(state)?.focus();
      return;
    }
    if(action==="lookup"){
      const form=button.closest("form");
      if(state.editor&&form) void lookupChannelUser(state,form);
      return;
    }
    if(!item?.allowed_operations?.includes(action)||!["disable","release","delete"].includes(action)) return;
    const change={operation:action==="release"?"unlink":action,identity_id:item.id,expected_revision:item.version};
    const description={release:"此账号将解除关联，历史记录会保留。",
      disable:"后续请求将不再使用此绑定，历史记录会保留。",
      delete:"此绑定将从默认列表移除。可通过「显示已删除」查看历史或重新核实后恢复。"}[action];
    channelUserDialog(state,action==="delete"?"删除渠道绑定":channelStatusActions[action]+"渠道身份",
      '<p>'+esc(description)+'</p>'+
      '<div class="cluster">'+btn("取消","dialog_close")+'<button type="button" class="btn btn-primary" data-channel-confirm>'+esc(channelStatusActions[action])+'</button></div>');
    dialog.querySelector("[data-channel-confirm]").addEventListener("click",()=>{
      dialog.close();
      void mutateChannelUser(state,change);
    },{once:true});
  });
  region.addEventListener("change",event=>{
    const form=event.target.closest("#channel-user-editor");
    const state=channelUser, editor=state?.editor;
    if(!form||!editor) return;
    const name=event.target.name;
    if(!["mode","channel","organization_id"].includes(name)) return;
    channelUserFormValues(editor,form);
    clearChannelUserLookup(state);
    if(name==="organization_id"){
      editor.organization=event.target.value;
      editor.query="";
      form.elements.namedItem("query").value="";
      form.querySelector("[data-channel-directory-results]").replaceChildren();
      channelUserFormError("");
      return;
    }
    if(name==="channel"){editor.channel=event.target.value;editor.organization="";editor.query="";}
    else editor.mode=event.target.value;
    display();
    region.querySelector('#channel-user-editor [name="'+name+'"]')?.focus();
  });
  region.addEventListener("input",event=>{
    if(event.target.id!=="channel-user-query"||!channelUser?.editor) return;
    clearChannelUserLookup(channelUser);
    event.target.closest("form").querySelector("[data-channel-directory-results]").replaceChildren();
    channelUserFormError("");
  });
  region.addEventListener("submit",event=>{
    if(event.target.id!=="channel-user-editor") return;
    event.preventDefault();
    const form=event.target,state=channelUser,editor=state?.editor;
    if(!editor||state.writing) return;
    if(editor.restoring){
      void mutateChannelUser(state,{operation:"restore",identity_id:editor.item.id,expected_revision:editor.item.version},form);
      return;
    }
    const data=new FormData(form);
    if(editor.mode==="pending"){
      const hint=String(data.get("account_hint")||"").trim();
      const label=String(data.get("organization_hint")||"").trim(), name=String(data.get("display_hint")||"").trim();
      if(!label||!name){channelUserFormError("请填写组织名称和账号显示名。");return;}
      void mutateChannelUser(state,{operation:"add_pending",organization_label:label,display_name:name,...(hint?{account_hint:hint}:{})},form);
      return;
    }
    const selection=data.get("directory_choice");
    const choice=selection==null?null:editor.results[Number(selection)];
    const organization=String(data.get("organization_id")||"");
    if(!organization||organization!==editor.resultOrganization||!choice){channelUserFormError("请先从当前组织的可信目录结果中选择账号。");return;}
    const change={directory_key:choice.directory_key};
    if(editor.item) Object.assign(change,{operation:"verify",identity_id:editor.item.id,expected_revision:editor.item.version});
    else change.operation="bind_verified";
    void mutateChannelUser(state,change,form);
  });
  function legacyAdministrationPermissions() {
    const links='<a class="list-group-item list-group-item-action" href="#administration">用户</a>'+
      '<a class="list-group-item list-group-item-action" href="#administration-admins">系统管理员</a>'+
      '<a class="list-group-item list-group-item-action active" href="#administration-permissions" aria-current="page">业务权限</a>';
    return '<section class="card settings-card workbench-account-directory"><div class="row g-0"><aside class="col-12 col-md-3 settings-nav">'+
      '<h2 class="subheader">平台设置</h2><nav class="list-group list-group-transparent" aria-label="平台设置">'+
      links+'</nav></aside>'+
      '<div class="col-12 col-md-9 settings-content">'+(settingsEditor ? settingsFormContent(settingsEditor) :
      '<div class="card-body"><h2 class="card-title mb-2">业务权限</h2><p class="text-secondary">按工作空间、项目和对象授予或撤销访问权限。</p></div>'+accountDirectory(true))+
      '</div></div></section>';
  }

  async function runAction(action, value) {
    switch (action) {
      case "master_attribution_list":
      case "master_attribution_more":
        await loadMasterAttributionList({more:action==="master_attribution_more",refresh:action==="master_attribution_list"});
        return;
      case "master_attribution_refresh":
        await loadMasterAttribution();
        $("#master-attribution-feedback")?.setAttribute("tabindex","-1");
        $("#master-attribution-feedback")?.focus({preventScroll:true});
        return;
      case "task_content": {
        const url=taskScopeRoute(value)+"/content";
        const data=await request(url);
        const task=directDetail?.task;
        const cases=listing(["用例","步骤","预期","操作"],data.cases.map(item=>[esc(item.title),esc(item.description),esc(item.expected),
          data.can_write_cases?btn("编辑用例","platform_edit_task_case",JSON.stringify([value,item.id])):""]),"暂无用例。");
        dialogContent("任务内容与用例",cases+'<div class="cluster mt-2">'+
          (data.can_edit?btn("编辑任务目标","platform_edit_task_goal",value):"")+
          (data.can_write_cases?btn("新增用例","platform_edit_task_case",JSON.stringify([value,null])):"")+close()+'</div>');
        return;
      }
      case "edit_task_goal":
      case "edit_task_case": {
        const [id,key]=action==="edit_task_case"?JSON.parse(value):[value,null];
        const url=taskScopeRoute(id)+"/content",data=await request(url);
        const item=data.cases.find(row=>row.id===key);
        const goal=action==="edit_task_goal";
        const field=(name,label,value)=>'<label class="form-label" for="content-'+name+'">'+esc(label)+'</label>'+
          '<textarea required class="form-control mb-2" id="content-'+name+'" name="'+name+'">'+esc(value||"")+'</textarea>';
        platformDialog(goal?"编辑任务目标":key?"编辑用例":"新增用例","",
          goal?field("objective","测试目标",directDetail?.task?.objective):
            field("title","用例标题",item?.title)+field("description","步骤",item?.description)+field("expected","预期",item?.expected),
          "保存",async form=>{
            const change={scope_version:data.scope_version,business_version:data.business_version,
              operation:goal?"edit":"case",...Object.fromEntries(form)};
            delete change.note;
            if(!goal){change.id=item?.id??null;change.version=item?.version??null;}
            await request(url,change);
            await refreshDirect();
          });
        return;
      }
      case "manual_artifacts": {
        const url=taskScopeRoute(value)+"/manual-artifacts";
        const data=await request(url);
        dialogContent("人工执行产物",listing(["标题","人工记录","提交人","尝试 / 代次","提交时间"],data.records.map(row=>
          [esc(row.title),esc(row.result),esc(row.submitter),esc(row.attempt_id+" / "+row.generation),esc(timestamp(row.submitted_at))]),
          "暂无人工执行产物。")+(data.submission?btn("提交人工执行产物","platform_manual_artifact_submit",value):"")+close());
        return;
      }
      case "manual_artifact_submit": {
        const url=taskScopeRoute(value)+"/manual-artifacts", data=await request(url), key=crypto.randomUUID();
        if(!data.submission)return notice("当前账号已不具备此执行代次的提交职责。");
        platformDialog("提交人工执行产物","",
          '<p>尝试 '+esc(data.submission.attempt_id)+' · 代次 '+esc(data.submission.generation)+'</p>'+
          formInput("title","产物标题")+ '<label class="form-label" for="manual-result">人工执行记录</label>'+
          '<textarea class="form-control" id="manual-result" name="result" required maxlength="16384"></textarea>',
          "提交",async form=>{
            await request(url,{...data.submission,business_version:data.business_version,request_key:key,
              title:form.get("title"),result:form.get("result")});
            await refreshDirect();
            notice("已保存人工执行产物。");
          });
        return;
      }
      case "duty_source_revoke": {
        platformDialog("撤回上游签发依据",
          terms([["依据标识",value]])+empty("关联的待签发和未执行职责会同时撤回，已完成办理保留审计。"),
          noteInput("撤回原因"),"确认撤回",async form=>{
            await request("/v1/workbench/scoped-duty-sources/"+encodeURIComponent(value)+"/revoke",{reason:form.get("note")});
            await refreshDirect();
            notice("签发依据已撤回。");
          });
        return;
      }
      case "project_asset_duties": {
        const [space,project]=JSON.parse(value);
        const route="/v1/workbench/workspaces/"+encodeURIComponent(space)+"/projects/"+encodeURIComponent(project)+"/project-duties";
        const data=await request(route);
        const states={upstream_unverified:"待核验来源",awaiting_expiry:"待补有效期",awaiting_confirmation:"待批准",approved:"待签发",
          issued:"已签发",consumed:"已采用",revoked:"已撤回",expired:"已到期"};
        const rows=data.appointments.map(item=>[esc(item.selector.revision_id),esc(item.grantee_id),esc(states[item.status]),
          esc(item.expires_at?timestamp(item.expires_at):"待补"),["approve","issue","revoke"].filter(op=>item["can_"+op]).map(op=>
            btn(({approve:"批准",issue:"签发",revoke:"撤回"})[op],"platform_project_asset_duty_action",JSON.stringify([space,project,item.id,op]))).join(" ")+
          (item.status==="issued"&&item.grantee_id===accountIdentity?.principal_id?
            btn("采用指定资产","platform_project_asset_duty_action",JSON.stringify([space,project,item.id,"adopt"])):"")+
          (item.can_revoke_source?btn("撤回签发依据","platform_duty_source_revoke",item.source_key):"")]);
        const ops=data.registration.map((rule,index)=>btn("登记版本 #"+rule.revision_id+" 的采用任命","platform_project_asset_duty_register",
          JSON.stringify([space,project,index])));
        dialogContent("跨空间资产采用",listing(["资产版本","受任人","状态","期限","操作"],rows,"当前项目没有可见的采用任命。")+
          '<div class="cluster">'+ops.join(" ")+close()+'</div>');
        return;
      }
      case "project_asset_duty_register": {
        const [space,project,index]=JSON.parse(value);
        const route="/v1/workbench/workspaces/"+encodeURIComponent(space)+"/projects/"+encodeURIComponent(project)+"/project-duties";
        const data=await request(route),rule=data.registration[index];
        if(!rule)return notice("项目权限已变化。");
        const people=data.eligible_members.filter(member=>![rule.issuer_id,rule.approver_id].includes(member.principal_id));
        if(!people.length)return notice("没有可用的目标项目受任人。");
        const key=crypto.randomUUID();
        platformDialog("登记跨空间资产采用",terms([["目标空间与项目",accessScope(space,project)],["资产修订","#"+rule.revision_id],
          ["签发人",rule.issuer_id],["独立批准人",rule.approver_id]]),
          scopeSelect("asset-duty-grantee","受任人",people.map(person=>[person.id,person.name]),people[0].id)+
          formInput("selection_key","选版请求标识")+formInput("verification_reference","适用性核验引用")+
          '<label class="form-label" for="asset-duty-expiry">到期时间</label><input type="datetime-local" id="asset-duty-expiry" name="expires_at" class="form-control mb-2">'+
          noteInput("登记理由"),"提交审批",async form=>{
            const expiry=form.get("expires_at");
            await request(route,{operation:"register",issuer_id:rule.issuer_id,request_key:key,
              grantee_membership_id:Number($("#scope-asset-duty-grantee").value),
              selector:{revision_id:rule.revision_id,selection_key:form.get("selection_key"),verification_reference:form.get("verification_reference")},
              expires_at:expiry?Math.floor(new Date(expiry).getTime()/1000):null,reason:form.get("note")});
            notice("采用任命已登记。");
          });
        return;
      }
      case "project_asset_duty_action": {
        const [space,project,id,operation]=JSON.parse(value);
        const target="/v1/workspaces/"+encodeURIComponent(space)+"/projects/"+encodeURIComponent(project);
        const route="/v1/workbench/workspaces/"+encodeURIComponent(space)+"/projects/"+encodeURIComponent(project)+"/project-duties";
        const item=(await request(route)).appointments.find(row=>row.id===id);
        if(!item)return notice("该采用任命已不可见。");
        const selector=item.selector;
        const adopted=operation==="adopt", label={approve:"批准",issue:"签发",revoke:"撤回",adopt:"采用"}[operation];
        platformDialog(label+"跨空间资产版本",terms([["目标范围",accessScope(space,project)],["修订","#"+selector.revision_id],
          ["受任人",item.grantee_id],["核验引用",selector.verification_reference],["绑定摘要",item.binding_digest],
          ["到期时间",item.expires_at?timestamp(item.expires_at):"待补"]]),adopted?"":noteInput("办理依据"),"确认",async form=>{
            if(adopted)await request(target+"/asset-revisions/"+selector.revision_id+"/adopt",
              {selection_key:selector.selection_key,verification_reference:selector.verification_reference});
            else await request(route,{operation,id,reason:form.get("note")});
            await loadProject();
            notice("跨空间资产"+label+"完成。");
          });
        return;
      }
      case "group_acceptance": {
        return openWorkbenchReport("group",value);
      }
      case "report_child": {
        if (!workbenchReport) return;
        const [id,item]=JSON.parse(value);
        return openWorkbenchReport("single",id,false,{group:workbenchReport.id,item});
      }
      case "report_parent": {
        const parent=workbenchReport?.parent;
        if (parent) return openWorkbenchReport("group",parent.group,false,null,null,parent.item);
        return;
      }
      case "report_decision": {
        const view=workbenchReport;
        if(!view?.canDecide || view.archived || view.conflict) return;
        view.form=value;
        renderReport(view);
        return;
      }
      case "report_refresh": {
        const view=workbenchReport;
        if(view) return openWorkbenchReport(view.kind,view.id,view.archived,view.parent,view);
        return;
      }
      case "report_publication_retry": {
        if(workbenchReport) return loadReportPublication(workbenchReport);
        return;
      }
      case "report_receipts_retry": {
        if(workbenchReport) return loadReportReceipts(workbenchReport);
        return;
      }
      case "report_attempt": {
        if(workbenchReport) return showReportAttempt(workbenchReport,...JSON.parse(value));
        return;
      }
      case "report_attachment": {
        const view=workbenchReport;
        if(!view) return;
        const [task,attempt,digest]=JSON.parse(value);
        try {
          const data=await request(taskScopeRoute(task)+"/attempts/"+attempt+"/evidence/"+encodeURIComponent(digest));
          if(workbenchReport!==view || !reportSessionValid(view)) return;
          dialogContent("报告原证据",terms([["来源","任务 #"+task+" · 尝试 #"+attempt],["SHA-256",digest]])+jsonView(data)+
            '<div class="cluster">'+btn("返回尝试","platform_report_attempt",JSON.stringify([task,attempt]))+
            btn("返回报告","platform_report_back")+close()+'</div>');
          dialog.classList.add("workbench-report-dialog");
        } catch(error) {
          if(![403,404].includes(error.status)) throw error;
          if(workbenchReport!==view || !reportSessionValid(view)) return;
          dialogContent("报告原证据",empty("当前账号无法读取这份源证据。")+
            '<div class="cluster">'+btn("返回报告","platform_report_back")+close()+'</div>');
        }
        return;
      }
      case "report_back": {
        if(workbenchReport) renderReport(workbenchReport);
        return;
      }
      case "business_duties": {
        const record=await request(taskScopeRoute(value)+"/business-duties");
        const names={review:"独立审核",accept:"单项最终验收",group_accept:"整单最终验收",release:"任务放行",
          share:"报告快照共享",control:"执行控制",delivery:"初次外发",retry_delivery:"补发原投递",asset_publish:"跨空间发布资产"};
        const state={upstream_unverified:"待核验来源",awaiting_expiry:"待补有效期",awaiting_confirmation:"待批准",approved:"待签发",
          issued:"已签发",consumed:"已办理",revoked:"已撤回",expired:"已到期"};
        const shortcut=record.registration.map((rule,index)=>btn(
          "登记"+({"task.review.decide":names.review,"task.accept":rule.object_kind==="demand_acceptance_report"?names.group_accept:names.accept,
            "task.release":names.release,"report_snapshot.share":names.share,"workspace.control.pause":"暂停",
            "workspace.control.take_over":"接管","workspace.control.hand_back":"交还","workspace.delivery.send":names.delivery,
            "workspace.delivery.retry":names.retry_delivery,"workspace.asset.share.publish":names.asset_publish}[rule.action]||rule.action),
          "platform_business_duty_register",JSON.stringify([value,index])));
        const rows=record.appointments.map(item=>[
          esc(names[item.selector.action]),esc(item.object_kind+" #"+item.object_id),esc(item.grantee_id),
          esc(state[item.status]),esc(item.expires_at?timestamp(item.expires_at):"待补"),
          ["approve","issue","revoke"].filter(op=>item["can_"+op]).map(op=>btn(
            {approve:"批准",issue:"签发",revoke:"撤回"}[op],"platform_business_duty_change",
            JSON.stringify([value,item.appointment_id,op]))).join(" ")+
          (item.status==="issued"&&item.grantee_id===accountIdentity?.principal_id&&["release","share","group_accept","control","delivery","retry_delivery","asset_publish"].includes(item.selector.action)?
            btn(({release:"查看计划并放行",share:"共享报告快照",group_accept:"查看整单验收",control:"办理执行控制",
              delivery:"入队外发",retry_delivery:"请求补发",asset_publish:"发布共享资产"})[item.selector.action],"platform_business_duty_execute",
              JSON.stringify([value,item.appointment_id])):"")+
          (item.can_revoke_source?btn("撤回签发依据","platform_duty_source_revoke",item.source_key):"")]);
        dialogContent("业务专项职责",
          listing(["动作","绑定对象","受任人","状态","有效期","操作"],rows,"当前没有可见的业务专项职责。")+
          '<div class="cluster mt-2">'+shortcut.join(" ")+close()+'</div>');
        return;
      }
      case "business_duty_register": {
        const [id,index]=JSON.parse(value), url=taskScopeRoute(id)+"/business-duties";
        const directory=await request(url), rule=directory.registration[index];
        if(!rule)return notice("正式任命依据已变化，请刷新任务。");
        const externalDelivery=["workspace.delivery.send","workspace.delivery.retry"].includes(rule.action);
        const members=directory.eligible_members.filter(member=>
          (externalDelivery||!member.system_identity)&&![rule.issuer_id,rule.approver_id].includes(member.principal_id));
        if(!members.length)return notice("当前空间没有可用的受任成员。");
        const type={"task.review.decide":"review","task.accept":rule.object_kind==="demand_acceptance_report"?"group_accept":"accept",
          "task.release":"release","report_snapshot.share":"share","workspace.control.pause":"control","workspace.control.take_over":"control",
          "workspace.control.hand_back":"control","workspace.delivery.send":"delivery","workspace.delivery.retry":"retry_delivery",
          "workspace.asset.share.publish":"asset_publish"}[rule.action];
        const scope=terms([["任务","#"+id],["专项动作",rule.action],["专项对象",rule.object_kind+" #"+rule.object_id],
          ["受信批准人",rule.approver_id],["签发人",rule.issuer_id]]);
        const purpose=type==="share"?scopeSelect("sharing-purpose","共享用途",
          [["prior_verification","引用既有验证"],["related_evidence","关联依据"]],"prior_verification"):"";
        const options=type==="share"?terms([["目标空间",rule.target_workspace_id],["目标项目",rule.target_project_id]])+
          formInput("target_report_version","目标报告版本","number")+purpose:
          type==="release"?scopeSelect("release-delivery","放行范围",[["true","委托整体"],["false","独立工作项"]],"true"):
          type==="delivery"?terms([["渠道",rule.delivery_channel],["固定接收方",rule.delivery_destination]]):
          type==="asset_publish"?terms([["目标空间",rule.target_workspace_id],["目标项目",rule.target_project_id]]):"";
        const key=crypto.randomUUID();
        platformDialog("登记业务专项","",scope+options+
          scopeSelect("business-grantee","受任人",members.map(member=>[member.id,member.name]),members[0].id)+
          '<label class="form-label" for="business-expiry">到期时间</label><input type="datetime-local" id="business-expiry" name="expires_at" class="form-control mb-2">'+
          noteInput("登记依据"),"提交审批",async form=>{
            const expiry=form.get("expires_at");
            const selector={action:type};
            if(type==="review"||type==="accept")selector.review_id=rule.object_id;
            if(type==="release")selector.demand_delivery=$("#scope-release-delivery").value==="true";
            if(type==="control")selector.control_action=rule.action.split(".").at(-1);
            if(type==="delivery")Object.assign(selector,{outbox_id:rule.object_id,channel:rule.delivery_channel,destination:rule.delivery_destination});
            if(type==="retry_delivery")selector.delivery_id=rule.object_id;
            if(type==="asset_publish")Object.assign(selector,{revision_id:rule.object_id,
              target_workspace_id:rule.target_workspace_id,target_project_id:rule.target_project_id});
            if(type==="share")Object.assign(selector,{kind:rule.object_kind==="group_snapshot"?"group":"review",
              snapshot_id:rule.object_id,target_workspace_id:rule.target_workspace_id,target_project_id:rule.target_project_id,
              target_report_version:Number(form.get("target_report_version")),purpose:$("#scope-sharing-purpose").value});
            const recipient=members.find(member=>String(member.id)===$("#scope-business-grantee").value);
            if(!recipient)return notice("请选择受任人。");
            await request(url,{operation:"register",selector,issuer_id:rule.issuer_id,
              grantee_membership_id:recipient.id,request_key:key,
              expires_at:expiry?Math.floor(new Date(expiry).getTime()/1000):null,reason:form.get("note")});
            notice("业务专项已登记。");
          });
        return;
      }
      case "business_duty_execute": {
        const [id,appointment_id]=JSON.parse(value), endpoint=taskScopeRoute(id)+"/business-duties";
        const item=(await request(endpoint)).appointments.find(row=>row.appointment_id===appointment_id&&row.status==="issued");
        if(!item)return notice("专项职责已变化，请刷新后重试。");
        const selector=item.selector;
        if(selector.action==="control"){
          await runAction("scope_control",selector.control_action);
        }else if(selector.action==="group_accept"){
          await runAction("group_acceptance",id);
        }else if(selector.action==="delivery"){
          platformDialog("提交指定外发","",terms([["报告事件",selector.outbox_id],["渠道",selector.channel],
            ["固定接收方",selector.destination]])+empty("提交后进入队列，实际送达按回执查证。"),"提交外发",async ()=>{
            await request("/v1/workbench/outbox/"+selector.outbox_id+"/deliveries",
              {channel:selector.channel,destination_ref:selector.destination});
            await refreshDirect();
          });
        }else if(selector.action==="retry_delivery"){
          const route="/v1/workbench/scoped-deliveries/"+selector.delivery_id;
          const proof=await request(route+"/retry-preview");
          platformDialog("请求补发原投递",
            terms([["原投递",selector.delivery_id],["当前代次",proof.generation],["渠道",proof.channel],["固定接收方",proof.destination]]),
            empty("接收方和载荷沿用原投递。"),"确认补发",async ()=>{
              await request(route+"/retry",{expected_generation:proof.generation});
              await refreshDirect();
            });
        }else if(selector.action==="asset_publish"){
          const scope=await request(taskScopeRoute(id)+"/business-duties");
          const path="/v1/workspaces/"+encodeURIComponent(scope.workspace_id)+"/asset-revisions/"+selector.revision_id+"/cross-space-publications";
          platformDialog("发布共享资产","",terms([["资产版本",selector.revision_id],["目标空间",selector.target_workspace_id],
              ["目标项目",selector.target_project_id]]),"确认发布",async ()=>{
            await request(path,{target_workspace_id:selector.target_workspace_id,target_project_id:selector.target_project_id});
            await refreshDirect();
          });
        }else if(selector.action==="release"){
          const url=taskScopeRoute(id)+"/plan/approval";
          const demand=selector.demand_delivery;
          const plan=await request(url+"?"+new URLSearchParams({demand_delivery:String(demand)}));
          const items=listing(["工作项","验证目标","等待原因"],plan.items.map(work=>[esc(work.key),esc(work.objective),esc(work.waiting_reason||"—")]),
            "暂无可放行工作项。");
          const record=terms([["Leader 尝试","#"+plan.leader_attempt_id],["计划版本",plan.expected_version],
            ["计划摘要",plan.proposal_digest],["交付范围",demand?"委托整体":"独立工作项"]])+items;
          if(!plan.can_release){dialogContent("计划预览",record+empty("此计划当前无法放行。")+close());return;}
          platformDialog("任务计划放行","",record+noteInput("放行依据"),"确认放行",async form=>{
            await request(url,{expected_version:plan.expected_version,leader_attempt_id:plan.leader_attempt_id,
              proposal_digest:plan.proposal_digest,demand_delivery:demand,note:form.get("note")});
            await refreshDirect();
          });
        }else if(selector.action==="share"){
          const {kind,snapshot_id,target_workspace_id,target_project_id,target_report_version,purpose}=selector;
          const identity=await request("/v1/tasks/"+id+"/report-snapshots/"+kind+"/"+snapshot_id+"/identity");
          const url="/v1/workspaces/"+encodeURIComponent(target_workspace_id)+"/projects/"+encodeURIComponent(target_project_id)+"/report-references";
          platformDialog("共享报告快照",
            terms([["源任务","#"+id],["源快照","#"+snapshot_id],["快照摘要",identity.digest],
              ["目标报告",target_workspace_id+" / "+target_project_id+" · v"+target_report_version],["用途",purpose]]),
            "", "确认共享",async ()=>{
              await request(url,{expected_report_version:target_report_version,source_task_id:Number(id),
                source_snapshot_id:snapshot_id, source_kind:kind,snapshot_digest:identity.digest,purpose});
              await refreshDirect();
            });
        }
        return;
      }
      case "business_duty_change": {
        const [id,appointment_id,operation]=JSON.parse(value),url=taskScopeRoute(id)+"/business-duties";
        const data=await request(url), item=data.appointments.find(row=>row.appointment_id===appointment_id);
        if(!item)return notice("该任命已不可见。");
        const operationName={approve:"批准",issue:"签发",revoke:"撤回"}[operation];
        platformDialog(operationName+"业务专项","",
          terms([["任务","#"+id],["作用域",accessScope(data.workspace_id,data.project_id)],["操作对象",item.object_kind+" #"+item.object_id],
            ["受任人",item.grantee_id],["范围与业务版本",item.scope_version+" / "+item.business_version],
            ["绑定摘要",item.binding_digest],["有效期",item.expires_at?timestamp(item.expires_at):"待补"]])+
          '<pre class="small text-wrap">'+esc(JSON.stringify(item.selector,null,2))+'</pre>'+noteInput("办理依据"),
          "确认",async form=>{
            await request(url,{operation,appointment_id,reason:form.get("note")});
            await refreshDirect();
            notice("业务专项已"+operationName+"。");
          });
        return;
      }
      case "evidence_duties": {
        const url=taskScopeRoute(value);
        const [data,approval]=await Promise.all([request(url+"/evidence-duties"),request(url+"/evidence-appointments")]);
        const states={upstream_unverified:"待核验来源",awaiting_expiry:"待补有效期",awaiting_confirmation:"待批准",approved:"已批准",revoked:"已撤回",expired:"已到期"};
        const appointmentRows=approval.appointments.map(item=>[
          esc(item.issuer_id),esc(item.grantee_id),esc(states[item.status]),
          '<span class="text-nowrap">任务 #'+esc(item.task_id)+' · 尝试 #'+esc(item.attempt_id)+'</span><br><code>'+esc(item.digest.slice(0,16))+'…</code>',
          esc(item.expires_at?timestamp(item.expires_at):"待补"),
          btn("依据详情","platform_evidence_appointment_decision",JSON.stringify([value,item.appointment_id,"details"]))+
          (item.can_approve?btn("批准","platform_evidence_appointment_decision",JSON.stringify([value,item.appointment_id,"approve"])):"")+
          (item.can_revoke?btn("撤回","platform_evidence_appointment_decision",JSON.stringify([value,item.appointment_id,"revoke"])):"")+
          (item.can_revoke_source?btn("撤回签发依据","platform_duty_source_revoke",item.source_key):"")]);
        const form=approval.registration.length===1&&approval.registration[0].members.length
          ?btn("登记专项任命","platform_evidence_appointment_register",value):"";
        dialogContent("原始证据专项",listing(["签发人","受任人","状态","任务 / 尝试 / 摘要","有效期","操作"],appointmentRows,
          "当前没有待办任命。","专项任命审批")+form+listing(["受任人","尝试","证据摘要","截止","操作"],data.map(item=>[esc(item.member),
          esc(item.attempt),esc(item.digest.slice(0,12)),esc(timestamp(item.expires_at)),
          btn(item.duty_id?"撤销":"签发","platform_evidence_duty_action",JSON.stringify([value,item.duty_id||item.authority_id,Boolean(item.duty_id)]))]),
          "当前没有可签发或撤销的原始证据授权。")+close());
        return;
      }
      case "evidence_appointment_register": {
        const url=taskScopeRoute(value)+"/evidence-appointments";
        const options=(await request(url)).registration;
        if(options.length!==1||!options[0].members.length)return notice("当前对象没有可办理的任命依据。");
        const option=options[0], key=crypto.randomUUID();
        platformDialog("登记专项任命","",
          '<p>签发人 '+esc(option.issuer_id)+'</p>'+
          scopeSelect("evidence-grantee","受任人",option.members.map(person=>[person.id,person.name]),option.members[0].id)+
          formInput("attempt_id","尝试编号","number")+formInput("digest","证据 SHA-256")+
          '<label class="form-label" for="evidence-expiry">到期时间</label><input type="datetime-local" id="evidence-expiry" name="expires_at" class="form-control mb-2">'+
          noteInput("登记原因"),"提交审批",async form=>{
            const expiry=form.get("expires_at");
            await request(url,{operation:"register",issuer_id:option.issuer_id,request_key:key,
              grantee_membership_id:Number($("#scope-evidence-grantee").value),attempt_id:Number(form.get("attempt_id")),
              digest:form.get("digest").trim(),expires_at:expiry?Math.floor(new Date(expiry).getTime()/1000):null,
              reason:form.get("note")});
            notice("任命已登记。");
          });
        return;
      }
      case "evidence_appointment_decision": {
        const [id,appointment_id,operation]=JSON.parse(value);
        const url=taskScopeRoute(id)+"/evidence-appointments";
        const item=(await request(url)).appointments.find(row=>row.appointment_id===appointment_id);
        if(!item)return notice("该任命依据已不可见。");
        const readout=terms([["动作","读取原始证据"],["任务与尝试","任务 #"+item.task_id+" · 尝试 #"+item.attempt_id],
          ["受任人",item.grantee_id],["签发人",item.issuer_id],
          ["作用域",accessScope(item.workspace_id,item.project_id)],["版本","作用域 v"+item.scope_version+" · 业务 "+item.business_version],
          ["有效期",item.expires_at?timestamp(item.expires_at):"待补"]])+
          '<label class="form-label" for="evidence-appointment-digest">已绑定证据摘要（SHA-256）</label>'+
          '<div class="input-group mb-3"><input id="evidence-appointment-digest" class="form-control font-monospace" readonly value="'+
            esc(item.digest)+'">'+btn("复制摘要","platform_copy_evidence_appointment_digest",item.digest)+'</div>';
        if(operation==="details") {
          dialogContent("已登记的证据依据",readout+close());
          return;
        }
        const approve=operation==="approve";
        platformDialog(approve?"批准专项任命":"撤回专项任命","",readout+noteInput(approve?"批准依据":"撤回原因"),"确认",async form=>{
          const change={operation,appointment_id,reason:form.get("note")};
          if(approve)change.expected_binding={task_id:item.task_id,attempt_id:item.attempt_id,digest:item.digest,
            scope_version:item.scope_version,business_version:item.business_version};
          await request(url,change);
          await refreshDirect();
        });
        return;
      }
      case "copy_evidence_appointment_digest": {
        const input=$("#evidence-appointment-digest");
        if(input?.value!==value)return;
        try{await navigator.clipboard.writeText(value);notice("已复制证据摘要。");}
        catch{input.focus();input.select();notice("证据摘要已选中，可按 Ctrl+C 复制。");}
        return;
      }
      case "evidence_duty_action": {
        const [id,key,revoke]=JSON.parse(value);
        const url=taskScopeRoute(id)+"/evidence-duties"+(revoke?"/revoke":"");
        platformDialog(revoke?"撤销原始证据专项":"签发原始证据专项","",
          noteInput(revoke?"撤销原因":"签发原因"),"确认",async form=>{
            await request(url,{[revoke?"duty_id":"authority_id"]:key,reason:form.get("note")});
            await refreshDirect();
          });
        return;
      }
      case "membership_add":
      case "membership_platform_admin": {
        const platform=action==="membership_platform_admin";
        const data=membershipData?.data;
        const users=platform?(await request("/v1/workbench/access")).users:data?.users;
        if(!users?.length)return notice("当前没有可选账号。");
        const options=users.map(u=>[u.principal_id,(u.name||u.username)+(u.email?" · "+u.email:"")]);
        membershipDialog(platform?"指定系统管理员":"添加成员",
          '<label class="form-label" for="membership-user-search">搜索平台用户</label><input class="form-control mb-2" id="membership-user-search" type="search">'+
          scopeSelect("membership-principal","平台用户",options,options[0][0])+
          (!platform?scopeSelect("membership-role","基础角色",basicMembershipRoles,"guest")+membershipRoleHelp():""),
          ()=>platform?{operation:"platform_admin",principal_id:$("#scope-membership-principal").value,expected_id:null,appointed:true}:
            {operation:"add",workspace_id:workspaceId,principal_id:$("#scope-membership-principal").value,base_role:$("#scope-membership-role").value});
        $("#membership-user-search").addEventListener("input",event=>{
          const query=event.target.value.toLowerCase();
          const select=$("#scope-membership-principal");
          select.innerHTML=options.filter(([,label])=>label.toLowerCase().includes(query))
            .map(([id,label])=>'<option value="'+esc(id)+'">'+esc(label)+'</option>').join("");
        });
        return;
      }
      case "membership_role": {
        const member=membershipData?.data.members.find(row=>String(row.id)===value);
        if(!member)return;
        membershipDialog("更改角色 · "+member.name,
          '<p>'+esc(accessScope(member.workspace_id,null))+' · 当前 '+esc(membershipRoles[member.base_role])+'</p>'+
          scopeSelect("membership-role","新基础角色",basicMembershipRoles,member.base_role)+membershipRoleHelp(),
          ()=>({operation:"role",id:member.id,version:member.version,base_role:$("#scope-membership-role").value}));
        return;
      }
      case "membership_write": {
        const change=JSON.parse(value);
        const member=membershipData?.data.members?.find(row=>row.id===change.id);
        const title=change.operation==="remove"?"移出本空间":change.appointed?"指定管理员":"解除管理员";
        membershipDialog(title,member?'<p>'+esc(member.name)+' · '+esc(accessScope(member.workspace_id,null))+'</p>':"",()=>change);
        return;
      }

      case "mcp_applications": {
        const data=await request("/v1/workbench/mcp-clients");
        dialogContent("客户端授权申请",listing(["客户端","用途","提交时间","操作"],data.applications.map(item=>[
          esc(item.client_name),esc(item.request.purpose),esc(timestamp(item.requested_at)),
          btn("审阅申请","platform_mcp_create",item.id)
        ]),"暂无待确认的客户端申请。")+close());
        return;
      }
      case "mcp_create": {
        const data=await request("/v1/workbench/mcp-clients");
        const application=value?data.applications.find(item=>item.id===value):null;
        if(value&&!application) throw new Error("申请已失效或已处理。");
        const clients=data.clients.filter(c=>!c.disabled_at&&(!application||c.id===application.client_id)&&
          (overview?.membership_authority!=="members"||c.project_id==null));
        if (!clients.length) {
          dialogContent("新建 MCP 授权",empty("当前范围没有可用的已登记客户端。")+close());
          return;
        }
        const options=new Map(clients.map(c=>[c.name+" · "+accessScope(c.workspace_id,c.project_id)+" ["+c.id+"]",c]));
        const form='<div><label class="form-label" for="mcp-client-choice">客户端与作用域</label>'+
          '<input class="form-control" id="mcp-client-choice" name="client" list="mcp-client-options" required>'+
          '<datalist id="mcp-client-options">'+[...options.keys()].map(key=>'<option value="'+esc(key)+'"></option>').join("")+
          '</datalist></div><div id="mcp-actions" class="my-3"></div>'+
          optionalField("days","有效期天数（默认 7，最长 30）","7")+
          optionalField("tasks","指定现有任务编号（可选，以逗号分隔）")+noteInput("委托用途");
        platformDialog("新建 MCP 授权","",form,"预览授权",f=>{
          const client=options.get(f.get("client"));
          if(!client) throw new Error("请从搜索结果中选择客户端。");
          const selected=f.getAll("mcp_action");
          if (!selected.length) throw new Error("请选择至少一项当前可委托的动作，或改选客户端。");
          const days=Number(f.get("days"));
          if (!Number.isInteger(days)||days<1||days>30) throw new Error("有效期须为 1 至 30 天。");
          const payload={client_id:client.id,workspace_id:client.workspace_id,project_id:client.project_id,
            actions:selected,purpose:f.get("note"),expires_at:days===7?null:Math.floor(Date.now()/1000)+days*86400,
            application_id:application?.id||null,task_ids:f.get("tasks").trim()?delegatedTaskIds(f.get("tasks")):null};
          platformDialog("确认 MCP 授权",terms([["客户端",client.name],["范围",accessScope(client.workspace_id,client.project_id)],
            ["动作",selected.join("、")],["有效期",days+" 天"],["用途",payload.purpose],
            ["具体任务",payload.task_ids?.join("、")||"按角色有效范围"]])+
            empty("高影响操作仍需单独业务确认。"),"","确认并登记",async()=>{
              const registered=await request("/v1/workbench/mcp-delegations",payload);
              await refreshOverview();
              dialogContent("授权待连接",terms([["委托编号",registered.grant_id],["一次性连接码",registered.connection_code]])+
                empty("将连接码交给已登记客户端发起绑定。")+close());
              return false;
            });
          return false;
        });
        const choice=$("#mcp-client-choice");
        const listActions=()=>{
          const client=options.get(choice.value);
          const available=client?.actions.filter(a=>a.available&&(!application||application.request.actions.includes(a.action)))||[];
          $("#mcp-actions").innerHTML=available.length?available.map(a=>
            '<label class="form-check"><input class="form-check-input" type="checkbox" name="mcp_action" value="'+esc(a.action)+'"'+
            (["task.read","task.list"].includes(a.action)?" checked":"")+'><span class="form-check-label">'+esc(a.name+" · "+a.sources.join("、"))+'</span></label>'
          ).join(""):client?empty("此客户端范围暂无可委托动作，请改选客户端。"):"";
        };
        choice.addEventListener("input",listActions);
        if(application){
          choice.value=[...options.keys()][0];
          $("#dialog-note").value=application.request.purpose;
          listActions();
        }
        return;
      }
      case "mcp_details": {
        const grant=overview.grants.find(g=>g.id===value);
        if(!grant) return;
        const canChange=Boolean(grant.purpose)&&grant.expires_at>Math.floor(Date.now()/1000)&&!grant.revoked_at&&
          !["pending_connection","expired"].includes(grant.status);
        const edits=grant.pending_change?btn("确认委托变更","platform_mcp_change",JSON.stringify([grant.id,"confirm"]))
          :canChange?["extend","renew","shorten","extend_resources","narrow_resources",...(grant.lost_actions?.length?["restore"]:[])].map(k=>
            btn({extend:"申请增加动作",renew:"申请续期",shorten:"缩短期限",extend_resources:"申请增加任务",
              narrow_resources:"缩小任务范围",restore:"重新确认失效动作"}[k],"platform_mcp_change",JSON.stringify([grant.id,k]))).join(""):"";
        const destructive=!grant.revoked_at&&["active","pending_connection","invalidated"].includes(grant.status)?
          (grant.status==="active"&&grant.actions.includes("task.read")&&grant.actions.some(action=>!["task.read","task.list"].includes(action))?
            btn("缩减为仅查询","platform_restrict",grant.id):"")+btn("撤销此委托","platform_revoke",grant.id):"";
        const authorizedObjects=listing(["动作","对象","当前来源","状态"],(grant.objects||[]).map(row=>[
          esc(actionName(row.action)),esc(row.kind+" / "+row.object),esc(row.sources.join("、")||"无"),
          row.lost_at?esc(delegationLossReason(row.loss_reason)+" · "+timestamp(row.lost_at)):grant.status==="active"&&grant.actions.includes(row.action)?"可用":"未生效"
        ]),"暂无对象明细。");
        const history=listing(["操作","时间","操作者","原因"],(grant.history||[]).map(row=>[
          esc(row.event==="delegation.permission_lost"?"动作失效 · "+actionName(row.action):({
            "delegation.request":"登记委托","delegation.connect":"客户端连接","delegation.request_change":"提交委托变更",
            "delegation.migration_requires_confirmation":"旧委托须重新确认","delegation.confirm_change":"确认委托变更","delegation.revoke":"撤销委托","delegation.restrict":"缩减委托"
          }[row.event]||row.event)),esc(timestamp(row.at)),esc(row.actor||"系统"),
          esc(row.event==="delegation.permission_lost"?delegationLossReason(row.reason)+"（对象 "+row.object+"）":row.reason)
        ]),"暂无变更记录。");
        dialogContent("MCP 委托详情",terms([["客户端",grant.client_name||grant.client_id],["范围",accessScope(grant.workspace_id,grant.project_id)],
          ["用途",grant.purpose],["已批准动作",grant.actions.map(actionName).join("、")],
          ["失效动作及原因",[...new Set((grant.objects||[]).filter(row=>row.lost_at)
            .map(row=>actionName(row.action)+"："+delegationLossReason(row.loss_reason)))].join("；")||"无记录"],
          ["状态",label(grant.status)],["最近核实调用",grant.last_used_at?timestamp(grant.last_used_at):"暂无"],
          ["到期",timestamp(grant.expires_at)],["版本",grant.version]])+
          '<h3>动作与对象</h3>'+authorizedObjects+'<h3>变更历史</h3>'+history+
          '<div class="cluster">'+edits+destructive+close()+'</div>');
        return;
      }
      case "mcp_change": {
        const [id,kind]=JSON.parse(value);
        const grant=overview.grants.find(g=>g.id===id);
        if(!grant) return;
        const data=await request("/v1/workbench/mcp-clients");
        const client=data.clients.find(c=>c.id===grant.client_id&&!c.disabled_at);
        const items=(client?.actions||[]).filter(a=>a.available&&(kind==="restore"
          ?grant.lost_actions.includes(a.action):!grant.actions.includes(a.action)));
        if(["restore","extend"].includes(kind)&&!items.length){
          dialogContent("委托变更",empty("当前没有符合条件的动作。")+close());
          return;
        }
        const pending=grant.pending_change;
        const resources=["extend_resources","narrow_resources"].includes(kind);
        const expiry=["renew","shorten"].includes(kind);
        const taskActions=[...new Set((grant.objects||[]).filter(row=>row.kind==="task").map(row=>row.action))]
          .filter(action=>grant.actions.includes(action));
        if(resources&&!taskActions.length){
          dialogContent("委托变更",empty("当前授权没有可调整范围的任务动作。")+close());
          return;
        }
        const title={extend:"申请增加动作",renew:"申请续期",shorten:"缩短期限",extend_resources:"申请增加任务",
          narrow_resources:"缩小任务范围",restore:"重新确认失效动作",confirm:"确认委托变更"}[kind];
        const fields=kind==="confirm"?"":expiry?formInput("new_expiry","新的到期时间","datetime-local"):
          resources?scopeSelect("resource_action","动作",taskActions.map(a=>[a,actionName(a)]),taskActions[0])+
            requiredField("task_ids","任务编号（以逗号分隔）"):
          items.map(a=>'<label class="form-check"><input class="form-check-input" name="action" type="checkbox" value="'+esc(a.action)+'">'+
            '<span class="form-check-label">'+esc(a.name)+'</span></label>').join("");
        const immediate=["shorten","narrow_resources"].includes(kind);
        platformDialog(title,kind==="confirm"?terms([["当前版本",grant.version],
          ["待确认动作",pending?.actions?.join("、")||pending?.action||"—"],["任务",pending?.task_ids?.join("、")||"—"],
          ["新到期时间",pending?.expires_at?timestamp(pending.expires_at):"—"]]):empty(immediate?"保存后立即按新范围判断。":"确认前继续使用当前授权。"),
          fields+noteInput("变更原因"),kind==="confirm"||immediate?"确认变更":"登记待确认",async f=>{
            const change=kind==="confirm"?null:expiry?{kind,expires_at:Math.floor(new Date(f.get("new_expiry")).valueOf()/1000)}:
              resources?{kind,action:f.get("resource_action"),task_ids:delegatedTaskIds(f.get("task_ids"))}:{kind,actions:f.getAll("action")};
            await request("/v1/workbench/mcp-delegations/"+encodeURIComponent(id)+"/changes",
              {expected_version:grant.version,reason:f.get("note"),change});
            await refreshOverview();
          });
        return;
      }
      case "mcp_clients": {
        const data=await request("/v1/workbench/mcp-clients");
        if(!data.manager) return;
        dialogContent("客户端管理",listing(["客户端","范围","状态","操作"],data.clients.map(c=>[
          esc(c.name),esc(accessScope(c.workspace_id,c.project_id)),c.disabled_at?"停用":"启用",
          c.disabled_at?btn("重新启用客户端","platform_mcp_client_enable",c.id):btn("停用客户端","platform_mcp_client_disable",c.id)
        ]),"暂无已登记客户端。")+btn("登记客户端","platform_mcp_client_register","",true)+
          btn("项目证据委托策略","platform_mcp_evidence_policy")+close());
        return;
      }
      case "mcp_client_disable":
        platformDialog("停用客户端",empty("该客户端的旧委托和待确认请求将失效。"),"","确认停用",async()=>{
          await request("/v1/workbench/mcp-clients/"+encodeURIComponent(value)+"/disable",{});
          await refreshOverview();
        });
        return;
      case "mcp_client_enable":
        platformDialog("重新启用客户端",empty("启用后会生成新的客户端凭据；已有委托仍需重新确认。"),"","确认启用",async()=>{
          const renewed=await request("/v1/workbench/mcp-clients/"+encodeURIComponent(value)+"/enable",{});
          dialogContent("新的客户端凭据",terms([["客户端编号",renewed.client_id],["客户端凭据",renewed.client_token]])+
            empty("凭据仅在此处显示一次。")+close());
          return false;
        });
        return;
      case "mcp_evidence_policy": {
        const scopes=await request("/v1/workbench/scope-admin");
        const pairs=scopes.projects.map(p=>[JSON.stringify([p.workspace_id,p.id]),accessScope(p.workspace_id,p.id)]);
        if(!pairs.length){
          dialogContent("项目证据委托策略",empty("没有可管理的项目。")+close());
          return;
        }
        platformDialog("项目证据委托策略",empty("允许只是开放选择。客户端和委托人也必须分别具备证据权限。"),
          scopeSelect("scope","项目",pairs)+scopeSelect("rule","证据委托",[["deny","禁止"],["allow","允许"]],"deny")+noteInput("变更原因"),
          "保存",async f=>{
            const [workspace_id,project_id]=JSON.parse(f.get("scope"));
            await request("/v1/workbench/mcp-evidence-policy",{workspace_id,project_id,allowed:f.get("rule")==="allow",reason:f.get("note")});
          });
        return;
      }
      case "mcp_client_register": {
        const scopes=await request("/v1/workbench/scope-admin");
        const pairs=[...scopes.workspaces.map(w=>[JSON.stringify([w.id,null]),w.name]),
          ...scopes.projects.map(p=>[JSON.stringify([p.workspace_id,p.id]),accessScope(p.workspace_id,p.id)])];
        const catalog=(await request("/v1/workbench/access")).catalog.filter(a=>a.delegable||
          ["task.review.decide","task.accept","task.control"].includes(a.action));
        const fields=requiredField("client","客户端标识")+requiredField("name","客户端名称")+scopeSelect("scope","客户端范围",pairs)+
          '<fieldset class="mt-3"><legend>可用动作</legend>'+catalog.map(a=>'<label class="form-check"><input type="checkbox" class="form-check-input" name="action" value="'+
            esc(a.action)+'"><span class="form-check-label">'+esc(a.name+(a.delegable?"":"（仅申请业务确认）"))+'</span></label>').join("")+'</fieldset>';
        platformDialog("登记客户端","",fields,"登记",async f=>{
          const [workspace_id,project_id]=JSON.parse(f.get("scope"));
          const created=await request("/v1/workbench/mcp-clients",{id:f.get("client"),name:f.get("name"),workspace_id,project_id,actions:f.getAll("action")});
          dialogContent("客户端已登记",terms([["客户端编号",created.client_id],["客户端凭据",created.client_token]])+
            empty("凭据仅在此处显示一次。")+close());
          return false;
        });
        return;
      }
      case "role_assign": {
        const choices=accessData.roles.filter(r=>assignableAccessRole(r)&&!r.archived_at);
        const level=r=>r.project_id?"project":r.workspace_id?"workspace":"platform";
        const field=(id,label)=>'<div class="mb-3"><label class="form-label" for="'+id+'">'+label+'</label>'+
          '<input class="form-control" id="'+id+'" list="'+id+'-options" required><datalist id="'+id+'-options"></datalist></div>';
        const levels=[["workspace","工作空间"],["project","项目"],["platform","平台"]].filter(([value])=>choices.some(r=>level(r)===value));
        const fields=scopeSelect("level","分配层级",levels,levels[0]?.[0])+field("access-workspace","工作空间")+
          field("access-project","项目")+field("access-role-choice","角色")+
          '<label class="form-check mt-3" id="access-cover"><input class="form-check-input" name="includes_projects" type="checkbox">'+
          '<span class="form-check-label">同时覆盖该空间的现有及新增项目</span></label>'+noteInput("分配原因");
        let roles=new Map();
        platformDialog("分配角色",empty("输入名称搜索，选择对应的工作空间、项目及角色。"),fields,"预览影响",form=>{
          const role=roles.get($("#access-role-choice").value);
          if (!role) throw new Error("请从当前作用域的搜索结果中选择角色。");
          return previewRoleChange({operation:"assign",principal_id:value,role_id:role.id,role_version:role.version,
            includes_projects:$("#scope-level").value==="workspace"&&form.has("includes_projects"),expires_at:null},form.get("note"));
        });
        const renderOptions=(input,items)=>$("#"+input.id+"-options").innerHTML=[...items.keys()].map(label=>
          '<option value="'+esc(label)+'"></option>').join("");
        const type=$("#scope-level"), workspace=$("#access-workspace"), project=$("#access-project"), role=$("#access-role-choice");
        const selectable=(input,present)=>{
          input.parentElement.hidden=!present;
          input.required=present;
        };
        const rebuild=()=>{
          const candidates=choices.filter(r=>level(r)===type.value);
          const spaces=new Map(candidates.filter(r=>r.workspace_id).map(r=>[accessScope(r.workspace_id,null)+" ["+r.workspace_id+"]",r.workspace_id]));
          selectable(workspace,type.value!=="platform");renderOptions(workspace,spaces);
          const w=spaces.get(workspace.value);
          const projects=new Map(candidates.filter(r=>r.workspace_id===w&&r.project_id)
            .map(r=>[accessScope(w,r.project_id)+" ["+r.project_id+"]",r.project_id]));
          selectable(project,type.value==="project");renderOptions(project,projects);
          roles=new Map(candidates.filter(r=>type.value==="platform"||
            (r.workspace_id===w&&(type.value!=="project"||r.project_id===projects.get(project.value))))
            .map(r=>[r.name+" ["+r.id+"]",r]));
          renderOptions(role,roles);
          $("#access-cover").hidden=type.value!=="workspace";
        };
        type.addEventListener("change",()=>{workspace.value="";project.value="";role.value="";rebuild();});
        workspace.addEventListener("input",()=>{project.value="";role.value="";rebuild();});
        project.addEventListener("input",()=>{role.value="";rebuild();});
        rebuild();
        return;
      }
      case "role_batch": {
        const [id,retry]=value.startsWith("[")?JSON.parse(value):[value,null];
        const role=accessData.roles.find(r=>r.id===id);
        if(!role) return;
        const choices=accessData.users.filter(u=>u.principal_id!==accessData.actor&&u.active&&(!retry||retry.includes(u.principal_id)));
        if(!choices.length){
          dialogContent("批量分配",empty("当前范围没有可办理的成员。")+close());
          return;
        }
        const fields='<fieldset><legend>选择用户</legend>'+choices.map(u=>'<label class="form-check"><input type="checkbox" class="form-check-input" name="user" value="'+
          esc(u.principal_id)+'"><span class="form-check-label">'+esc(u.name+" · "+u.username)+'</span></label>').join("")+'</fieldset>'+
          (role.workspace_id&&!role.project_id?'<label class="form-check"><input class="form-check-input" name="children" type="checkbox"><span class="form-check-label">覆盖现有及新增项目</span></label>':"")+
          noteInput("分配原因");
        platformDialog("批量分配",terms([["角色",role.name],["范围",accessScope(role.workspace_id,role.project_id)]]),
          fields,"预览影响",f=>previewRoleChange({operation:"assign_batch",principal_ids:f.getAll("user"),
            role_id:role.id,role_version:role.version,includes_projects:f.has("children"),expires_at:null},f.get("note")));
        return;
      }
      case "role_remove":
      case "role_coverage": {
        const assignment=accessData.assignments.find(item=>String(item.id)===value);
        if (!assignment) return;
        const coverage=action==="role_coverage";
        const opt=coverage?'<label class="form-check"><input class="form-check-input" type="checkbox" name="children"'+
          (assignment.includes_projects?" checked":"")+'><span class="form-check-label">覆盖现有及新增项目</span></label>':"";
        platformDialog(coverage?"编辑覆盖范围":"移除角色","",opt+noteInput("变更原因"),"预览影响",form=>
          previewRoleChange({operation:coverage?"change_coverage":"remove",id:assignment.id,expected_version:assignment.version,
            ...(coverage?{includes_projects:form.has("children")}:{})},form.get("note")));
        return;
      }
      case "role_archive": {
        const role=accessData.roles.find(item=>item.id===value);
        if (!role) return;
        platformDialog("归档角色",terms([["角色",role.name]]),noteInput("归档原因"),"预览影响",form=>
          previewRoleChange({operation:"archive",id:role.id,expected_version:role.version},form.get("note")));
        return;
      }
      case "role_edit":
      case "role_copy": {
        const source=accessData.roles.find(item=>item.id===value);
        const editing=source&&action==="role_edit";
        const options=[...(accessData.platform_manager?[["","平台"]]:[]),
          ...accessData.editable_scopes.map(s=>[JSON.stringify([s.workspace_id,s.project_id]),s.name])];
        const selected=source?.workspace_id?JSON.stringify([source.workspace_id,source.project_id]):"";
        const fields=requiredField("name","角色名称",editing?source.name:source?source.name+"（副本）":"")+
          optionalField("description","用途",source?.description)+(editing?terms([["管理归属",accessScope(source.workspace_id,source.project_id)]])
            :scopeSelect("ownership","管理归属",options,selected))+
          '<fieldset class="mt-3"><legend>权限集合</legend><div id="access-role-actions"></div></fieldset>'+noteInput("变更原因");
        const identify=value=>value?JSON.parse(value):[null,null];
        const key=editing?source.id:crypto.randomUUID();
        platformDialog(editing?"编辑角色":"新建角色","",fields,"预览影响",form=>{
          const [workspace_id,project_id]=identify(editing?selected:form.get("ownership"));
          return previewRoleChange({operation:"save_role",id:key,name:form.get("name"),description:form.get("description"),
            workspace_id,project_id,expected_version:editing?source.version:null,actions:form.getAll("action")},form.get("note"));
        });
        const ownership=$("#scope-ownership");
        const renderActions=()=>{
          const [w,p]=identify(ownership?ownership.value:selected);
          $("#access-role-actions").innerHTML=accessData.catalog.filter(item=>item[p?"project":w?"workspace":"platform"]).map(a=>
            '<label class="form-check"><input class="form-check-input" type="checkbox" name="action" value="'+esc(a.action)+'"'+
            (source?.actions.includes(a.action)?" checked":"")+'><span class="form-check-label">'+esc(a.name)+'</span></label>').join("");
        };
        ownership?.addEventListener("change",renderActions);
        renderActions();
        return;
      }
      case "summary_refresh": return loadSummary();
      case "summary_day": {
        const url=new URL(location.href);
        url.searchParams.set(summaryDayParam,value);
        history.replaceState(history.state,"",url);
        return loadSummaryDay(value);
      }
      case "summary_more": return loadSummaryDay(summaryDay.day,value);
      case "summary_close": {
        const url=new URL(location.href);
        url.searchParams.delete(summaryDayParam);
        history.replaceState(history.state,"",url);
        summaryDay=null; dayIssue=""; dayGeneration++; display();
        region.querySelector('[data-action="platform_summary_day"][data-value="'+value+'"]')?.focus();
        return;
      }
      case "scope_first_admin": {
        const space=scopeCatalog?.workspaces.find(item=>item.id===value && item.can_appoint_first);
        if(!space || route()!=="scope-workspaces") return;
        const directory=await request("/v1/workbench/memberships?"+new URLSearchParams({workspace_id:space.id}));
        if(route()!=="scope-workspaces" || !directory.administrator_recovery) return;
        const fields=terms([["工作空间",space.name],["审批人",accountIdentity?.display_name||accountIdentity?.principal_id]])+
          '<p>仅对没有可用管理员的空间生效。已有成员保留基础角色，新成员以游客角色加入。</p>'+firstAdminPicker();
        membershipDialog("指定首任空间管理员",fields,()=>{
          const principal=$("#first-admin-candidate").value;
          const member=directory.members.find(item=>item.principal_id===principal && item.state!=="removed");
          return {operation:"first_space_admin",workspace_id:space.id,principal_id:principal,
            expected_membership_version:member?.version??null};
        },{saved:loadScopeAdmin,firstAdmin:true});
        bindFirstAdminPicker();
        return;
      }
      case "scope_edit": {
        const {kind,item}=JSON.parse(value);
        const creating=!item;
        const projectScoped=kind==="project" && !engineeringMode;
        const chosen=projectScoped?workspaceId:null;
        const workspace=projectScoped?scopeCatalog?.workspaces.find(entry=>entry.id===chosen):null;
        if(projectScoped && (!chosen || (creating?!workspace?.can_create_project:item.workspace_id!==chosen))) return;
        const title=(creating?"创建":"编辑")+(kind==="workspace"?"工作空间":"项目");
        const fixed=(name,label,value,caption=value)=>'<input type="hidden" name="'+name+'" value="'+esc(value)+'">'+terms([[label,caption]]);
        const appointOnCreate=kind==="workspace" && creating && scopeCatalog?.membership_authority;
        const owner=optionalField("owner_id","负责人主体 ID",item?.owner_id);
        const description=kind==="project"?'<div><label class="form-label" for="scope-project-description">项目描述</label>'+
          '<textarea class="form-control" id="scope-project-description" name="description" rows="4" aria-describedby="scope-project-description-limit">'+
          esc(item?.description||"")+'</textarea><div class="form-hint" id="scope-project-description-limit">选填，最多 2000 字。</div></div>':"";
        const fields=(creating?requiredField("id","标识"):fixed("id","标识",item.id))+
          requiredField("name","名称",item?.name)+description+owner+
          (kind==="workspace"?(creating?requiredField("organization_id","组织 ID"):fixed("organization_id","组织 ID",item.organization_id)):
            (projectScoped?fixed("workspace_id","所属工作空间",chosen,workspace?.name||accessScope(chosen,null)):
              creating?scopeSelect("workspace_id","所属工作空间",scopeCatalog.workspaces.filter(x=>x.status==="active").map(x=>[x.id,x.name]),workspaceId):
              fixed("workspace_id","所属工作空间",item.workspace_id))+
            scopeSelect("kind","项目类型",[["other","专项测试"],["iteration","迭代"],["release","发布"],["maintenance","维护"]],item?.kind||"other"))+
          (appointOnCreate?fixed("status","状态","active","启用")+
            '<h3 class="h4 mt-3">首任空间管理员</h3>'+terms([["审批人",accountIdentity?.display_name||accountIdentity?.principal_id]])+
            '<p>保存时会为具名受任人建立游客成员关系和空间管理职责。负责人字段单独维护。</p>'+
            firstAdminPicker()+requiredField("first_admin_reason","任命原因"):
            scopeSelect("status","状态",[["active","启用"],["inactive","归档"]],item?.status||"active"));
        platformDialog(title,"",fields,appointOnCreate?"创建并确认任命":"保存",async form=>{
          const {status,owner_id,...fields}=Object.fromEntries(form);
          if(projectScoped && (route()!=="scope-projects" || workspaceId!==chosen || fields.workspace_id!==chosen)) {
            throw new Error("工作空间已切换，请从当前空间重新打开项目表单。");
          }
          if(kind==="project"){
            fields.description=String(fields.description??"").replace(/\r\n?/g,"\n").trim();
            if([...fields.description].length>2000) throw new Error("项目描述最多 2000 字。");
          }
          await request("/v1/workbench/scope-admin",{operation:kind,...fields,owner_id:owner_id.trim()||null,active:status==="active",create:creating});
          await loadScopeAdmin();
        });
        if(appointOnCreate) bindFirstAdminPicker();
        if(projectScoped) {
          dialog.dataset.projectWorkspace=chosen;
          dialog.addEventListener("close",()=>{delete dialog.dataset.projectWorkspace;},{once:true});
        }
        return;
      }
      case "scope_grant":
      case "scope_revoke": {
        const revoke=action==="scope_revoke", grant=revoke?JSON.parse(value):null;
        const available=[...new Map([...scopeCatalog.projects.map(x=>[x.workspace_id,x.workspace_id]),
          ...scopeCatalog.workspaces.map(x=>[x.id,x.name])])];
        const field=revoke?terms([["成员",grant.principal_id],["权限",grant.action]]):
          scopeSelect("workspace_id","授权范围",[...(scopeCatalog.platform?[["","平台（运行／接入查看）"]]:[]),...available],workspaceId)+
          optionalField("project_id","项目 ID（工作空间级留空）")+requiredField("principal_id","成员主体 ID")+
          scopeSelect("action","权限",[["project.read","项目查看"],["task.read","任务查看"],["task.evidence.read","任务证据"],
            ["task.create","创建任务"],["task.release","放行任务"],["task.review.create","发起审核"],["task.review.decide","审核决定"],
            ["task.accept","验收"],["task.control","运行控制"],["delivery.retry","补发"],["operations.read","运行监督查看"],
            ["integration.read","接入交互查看"],["workspace.manage","工作空间管理"],["project.manage","项目管理"]],"project.read");
        platformDialog(revoke?"撤销授权":"分配授权","",field+noteInput("授权原因"),revoke?"确认撤销":"保存授权",async form=>{
          const data=grant||Object.fromEntries(form);
          await request("/v1/workbench/scope-admin",{operation:"grant",workspace_id:data.workspace_id||null,project_id:data.project_id||null,
            principal_id:data.principal_id,action:data.action,active:!revoke,reason:form.get("note")});
          await loadScopeAdmin();
        });
        return;
      }
      case "task_lifecycle_view":
      case "task_lifecycle_view_report":
      case "task_lifecycle": {
        const [rawId,suffix]=value.split(":");
        const id=existingId(rawId);
        const viewOnly=action!=="task_lifecycle";
        const mode=viewOnly?"view":suffix;
        if (!id||(!viewOnly&&!Object.hasOwn(taskControlLabels,mode))||!accountIdentity) return;
        const prior=taskControlDialog;
        const opener=prior?.opener??document.activeElement;
        const state={id,action:mode,opener,url:location.href,actor:accountIdentity.principal_id,
          readonly:suffix==="readonly"||action==="task_lifecycle_view_report",
          fromReport:action==="task_lifecycle_view_report"?workbenchReport:null,
          column:opener?.closest("[data-project-column]")?.dataset.projectColumn,
          retryKey:JSON.stringify([accountIdentity.principal_id,id,mode])};
        taskControlDialog=state;
        if (!viewOnly) return readTaskControlPreview(state);
        taskControlDialogContent(state,'<p role="status">正在读取执行状态…</p>'+taskControlBack(state));
        return readTaskControlStatus(state);
      }
      case "task_lifecycle_back_report":
        return restoreTaskControlReport();
      case "task_lifecycle_retry": {
        if (taskControlDialog) return readTaskControlPreview(taskControlDialog);
        return;
      }
      case "task_lifecycle_status": {
        if (taskControlDialog) return readTaskControlStatus(taskControlDialog);
        return;
      }
      case "scope_control": {
        const task=scopedTask(), fence=directDetail?.control, attempt=fence?.attempt;
        if (!task || !attempt || !canScopedControl(value)) return;
        const title={pause:"暂停执行",take_over:"接管任务",hand_back:"交还执行"}[value];
        platformDialog(title,terms([["任务",task.id],["执行代次",attempt.generation]]),noteInput(value==="hand_back"?"对账引用":"办理原因"),"确认",async form=>{
          const note=form.get("note");
          const action=value==="hand_back" ? {kind:value,reconciliation_reference:note,
            recovery:{kind:"restart_from_frozen_manifest",checkpoint_digest:attempt.checkpoint_digest}} : {kind:value,reason:note};
          await request(taskScopeRoute(task.id)+"/control",{request_key:crypto.randomUUID(),expected_version:fence.version,
            attempt_id:attempt.attempt_id,generation:attempt.generation,action});
          await refreshDirect();
        });
        return;
      }
      case "record_open":
      case "record_back": {
        const url=new URL(location.href);
        if (action==="record_open") {
          const record=recordView?.records.find(row=>row.key===value);
          if (!record) return;
          url.searchParams.set("record",value);
          url.searchParams.set("record_workspace",record.workspace_id);
        } else {
          url.searchParams.delete("record");
          url.searchParams.delete("record_workspace");
        }
        history.replaceState(history.state,"",url);
        if (!await loadRecords()) return;
        if (action==="record_open") $("#record-detail-start")?.focus({preventScroll:true});
        else focusRecord(value);
        return;
      }
      case "record_more": await loadRecords(Number(value)); return;
      case "record_retry": {
        if (!recordDetail || recordDetail.key!==value) return;
        const current=recordDetail;
        platformDialog("补发原投递",terms([["原投递",value]]),empty("仅重新排队已确认失败的原投递。"),"确认补发",async()=>{
          await request("/v1/workbench/scoped-deliveries/"+value.split(":")[1]+"/retry",{expected_generation:current.generation});
          await loadRecords();
        });
        return;
      }
      case "project_more": {
        const project=selectedProject();
        const current=projectView;
        if (!project || current?.tasks?.next_after!==Number(value)) return;
        const next=await projectTasks(project,Number(value));
        if (project!==selectedProject() || current!==projectView || current.tasks.next_after!==Number(value)) return;
        current.tasks={...next,tasks:[...current.tasks.tasks,...next.tasks]};
        display();
        return;
      }
      case "project_create": {
        const project=selectedProject();
        if (!project) return;
        const key=crypto.randomUUID();
        platformDialog("发起项目任务",terms([["项目",project.name||project.id]]),noteInput("测试目标"),"创建项目任务",async form=>{
          const task=await request("/v1/tasks",{workspace_id:project.workspace_id,project_id:project.id,external_id:key,objective:form.get("note"),role_id:"test-worker"});
          await runAction("task",String(task.id));
        });
        return;
      }
      case "sort_task_created": {
        const previous=taskCreatedSort;
        taskCreatedSort=previous==="created_desc"?"created_asc":"created_desc";
        try { await refreshOverview(); }
        catch(error) { taskCreatedSort=previous; display(); throw error; }
        $("[data-action=platform_sort_task_created]")?.focus();
        return;
      }
      case "refresh_tasks":
        await refreshOverview();
        return;
      case "clear_task_search":
        await searchTasks("");
        return;
      case "query_task":
        if (engineeringMode) {
          location.hash="task";
          $("#task-entry").open=true;
          $("#receipt").focus();
        } else {
          platformDialog("按任务编号查询","",formInput("task_id","任务编号","number"),"查看任务",async form=>{
            const id=Number(form.get("task_id"));
            if (!Number.isSafeInteger(id) || id<1) throw new Error("请输入有效的任务编号。");
            await request(taskScopeRoute(id));
            await runAction("task",String(id));
          });
        }
        return;
      case "cancel_settings":
        settingsEditor=null;
        display();
        return;
      case "account_clear_search":
        accountSearch="";
        administrationAccounts=null;
        await runAction("account_list","");
        $("#platform-account-query")?.focus();
        return;
      case "account_list": {
        const page=route(), identity=accountIdentity?.principal_id, ticket=++accountSearchGeneration;
        const query=accountSearch?("?"+new URLSearchParams({q:accountSearch})):"";
        const list=await request("/v1/workbench/account-admin/accounts"+query);
        if (ticket!==accountSearchGeneration || identity!==accountIdentity?.principal_id || page!==route()) return;
        if (accountIdentity?.administrator && page.startsWith("administration")) {
          administrationAccounts = list;
          settingsEditor = null;
          if (dialog.open && !dialog.querySelector("[data-channel-user-dialog], [data-delete-account-dialog]")) dialog.close();
          display();
        } else {
          dialogContent("账户管理",accountTable(list,false,false)+'<div class="cluster space-top">'+
            btn("登记人员账号","platform_account_provision","",true)+close()+'</div>');
        }
        return;
      }
      case "account_provision": {
        const adminOption = accountIdentity?.superadministrator && overview?.membership_authority!=="members" ?
          '<label class="form-check"><input class="form-check-input" name="administrator" type="checkbox"><span class="form-check-label">设为平台管理员</span></label>' : "";
        settingsForm("登记人员账号",empty("核对人员身份和平台主体后登记。"),
          formInput("username","登录账号") + formInput("display_name","核验后的姓名") +
          formInput("principal_id","稳定平台主体") + adminOption,"创建开通码",async form=>{
            const result=await request("/v1/workbench/account-admin/accounts",
              {username:form.get("username"),display_name:form.get("display_name"),principal_id:form.get("principal_id"),
                administrator:form.has("administrator")});
            if (settingsEditor) await runAction("account_list","");
            showInvitation(result);
            return false;
          });
        return;
      }
      case "account_role": {
        const target=JSON.parse(value);
        const title=target.administrator ? "撤销管理员" : "设为管理员";
        platformDialog(title,terms([["账号",target.username]]),empty("此账户需要重新登录以使用变更后的权限。"),title,async()=>{
          await request("/v1/workbench/account-admin/accounts/"+encodeURIComponent(target.username)+"/role",{administrator:!target.administrator});
          await runAction("account_list","");
          return false;
        });
        return;
      }
      case "account_permission": {
        const base="/v1/workbench/account-admin/accounts/"+encodeURIComponent(value)+"/permissions";
        settingsForm("业务授权",terms([["授权账号",value]]),
          selectInput("operation","操作",["授予","撤销"])+formInput("workspace_id","工作空间 ID")+
           '<div><label class="form-label" for="grant-project">项目 ID（工作空间级授权可留空）</label><input id="grant-project" name="project_id" class="form-control"></div>'+
          formInput("action","权限动作（如 task.read）","text","在对应业务页中查阅权限动作及对象。")+formInput("object_kind","对象种类（如 task）")+
          formInput("object_id","对象 ID（所有同类对象填写 *）")+noteInput("授权原因"),"保存授权",async form=>{
            const {operation,workspace_id,project_id,action,object_kind,object_id,note}=Object.fromEntries(form);
            await request(base,{active:operation==="授予",workspace_id,project_id:project_id.trim()||null,action,object_kind,object_id,reason:note});
            await runAction("account_list","");
            return false;
          });
        return;
      }
      case "account_delete": {
        const account=channelUser?.data?.account;
        if(account?.username!==value||accountIdentity?.superadministrator!==true||
          account.superadministrator||account.principal_id===accountIdentity.principal_id) return;
        platformDialog("删除用户",'<div data-delete-account-dialog>'+terms([["姓名",account.display_name||account.username],
          ["账号",account.username]])+'</div>',empty("删除后该用户将无法登录，现有会话和权限立即失效，渠道身份将解除。历史任务、办件和审计记录会保留。此操作无法恢复。"),
          "确认删除",async()=>{
            try {
              const result=await request("/v1/workbench/account-admin/accounts/"+encodeURIComponent(account.username)+"/delete",
                {expected_active:account.active===true});
              if(result?.deleted!==true) throw new Error("未能确认删除结果，请刷新用户列表核对。");
            } catch(error) {
              if(error.status===409) throw new Error(error.message?.includes("available administrator")?
                "该用户是某个工作空间唯一可用的管理员。请先为该空间指定另一位可用管理员。":"账号状态已变更，请刷新用户详情后重试。");
              if(error.status===403) throw new Error("当前账号无权删除该用户。");
              throw error;
            }
            administrationAccounts=administrationAccounts?.filter(row=>row.username!==account.username);
            if(channelUser?.username===account.username) location.hash="#administration";
            notice("用户已删除。");
          },{cancelLabel:"取消"});
        return;
      }
      case "account_status":
      case "account_recover":
      case "account_reinvite": {
        const statusChange=action==="account_status";
        const reset=action==="account_recover";
        const target=statusChange?JSON.parse(value):{username:value};
        const base="/v1/workbench/account-admin/accounts/"+encodeURIComponent(target.username);
        const title=statusChange?(target.active?"启用账户":"停用账户"):reset?"重置密码":"重发开通邀请";
        const description=statusChange?(target.active?"本人可重新登录。":"现有会话将失效。"):
          reset?"核对本人身份后再办理。旧密码和会话立即失效，用户需用一次性临时密码登录并改密。":"原开通码将失效。";
        platformDialog(title,terms([["账号",target.username]]),empty(description),"确认",async()=>{
          const result=await request(base+(statusChange?"/status":reset?"/recovery":"/invitation"),statusChange?{active:target.active}:{});
          if (statusChange && route()==="access") {
            await refreshOverview();
            await loadAccess();
            return;
          }
          if (statusChange) await runAction("account_list","");
          else if (reset) showTemporaryPassword(result);
          else showInvitation(result);
          return false;
        });
        return;
      }
      case "tasks_tab":
        tasksSubTab=value==="pending"?"pending":"tasks";
        display();
        if (tasksSubTab==="pending") await loadPendingIntakeCases();
        return;
      case "refresh_pending_cases":
        await loadPendingIntakeCases();
        return;
      case "more_pending_cases":
        await loadPendingIntakeCases(Number(value)||0);
        return;
      case "copy_uuid":
        if (value && navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(value);
          notice("已复制完整 UUID："+value);
        }
        return;
      case "test_identities": {
        const ws=workspaceId||overview?.workspaces?.[0]?.id;
        if(!ws) return;
        const data=await request("/v1/workbench/workspaces/"+encodeURIComponent(ws)+"/test-identities");
        const items=data.items||[];
        const projects=(overview?.projects||[]).filter(p=>p.workspace_id===ws&&p.status!=="inactive");
        const verLabel={unverified:"未验证",verified:"已验证",failed:"验证未通过"};
        const stLabel={active:"启用",disabled:"已停用"};
        const rowsHtml=items.length?listing(["别名","系统/环境","角色","账号(脱敏)","状态/验证","操作"],items.map(it=>[
          '<strong>'+esc(it.alias)+'</strong><div class="small text-secondary">'+esc((it.allowed_origins||[]).join("、"))+'</div>',
          esc(it.target_system+" · "+it.environment),
          esc(it.business_role),
          esc(it.username_masked),
          esc((stLabel[it.status]||it.status)+" · "+(verLabel[it.verification_state]||it.verification_state)+" · 引用 "+it.reference_count),
          '<div class="cluster">'+
            (it.status==="active"
              ?'<button type="button" class="btn btn-sm btn-outline-warning" data-action="platform_test_identity_toggle" data-value="'+esc(JSON.stringify({ws,id:it.id,version:it.version,action:"disable"}))+'">停用</button>'
              :'<button type="button" class="btn btn-sm btn-outline-success" data-action="platform_test_identity_toggle" data-value="'+esc(JSON.stringify({ws,id:it.id,version:it.version,action:"restore"}))+'">恢复</button>')+
            (projects.length&&it.status==="active"
              ?'<button type="button" class="btn btn-sm btn-outline-primary" data-action="platform_test_identity_bind" data-value="'+esc(JSON.stringify({ws,id:it.id,alias:it.alias,project:projects[0].id}))+'">设为项目默认</button>':"")+
          '</div>'
        ]),"暂无测试身份"):'<p class="text-secondary">当前工作空间尚未登记测试身份。</p>';
        const addForm='<hr><h3 class="h6">新增测试身份（凭据经 DPAPI 加密保管，仅展示脱敏标识）</h3>'+
          '<div class="row g-2">'+
          '<div class="col-6"><label class="form-label">别名</label><input class="form-control" name="alias" required placeholder="例如 workbench-readonly"></div>'+
          '<div class="col-6"><label class="form-label">目标系统</label><input class="form-control" name="target_system" required value="SPECUS"></div>'+
          '<div class="col-6"><label class="form-label">环境</label><input class="form-control" name="environment" required value="local"></div>'+
          '<div class="col-6"><label class="form-label">业务角色</label><input class="form-control" name="business_role" required value="tester"></div>'+
          '<div class="col-12"><label class="form-label">登录地址（限定允许代填的站点）</label><input class="form-control" name="login_url" required value="'+esc(location.origin+"/workbench")+'"></div>'+
          '<div class="col-6"><label class="form-label">登录账号</label><input class="form-control" name="username" required autocomplete="off"></div>'+
          '<div class="col-6"><label class="form-label">登录密码</label><input class="form-control" type="password" name="password" required autocomplete="new-password"></div>'+
          (projects.length?'<div class="col-12"><label class="form-label">同时绑定为项目默认</label><select class="form-select" name="bind_project"><option value="">暂不绑定项目</option>'+projects.map(p=>'<option value="'+esc(p.id)+'">'+esc(p.name||p.id)+'</option>').join("")+'</select></div>':"")+
          '</div>';
        platformDialog("空间测试身份库 · "+ws,rowsHtml,addForm,"保存新身份",async form=>{
          const created=await request("/v1/workbench/workspaces/"+encodeURIComponent(ws)+"/test-identities",{
            alias:form.get("alias"),target_system:form.get("target_system"),environment:form.get("environment"),
            business_role:form.get("business_role"),login_url:form.get("login_url"),auth_method:"password",
            username:form.get("username"),password:form.get("password")
          });
          const bp=form.get("bind_project");
          if(bp && created?.id){
            await request("/v1/workbench/workspaces/"+encodeURIComponent(ws)+"/projects/"+encodeURIComponent(bp)+"/test-identities",{
              action:"set_default",identity_id:created.id,is_default:true
            });
          }
          notice("已保存测试身份（未验证），凭据已加密保管。");
        });
        return;
      }
      case "test_identity_toggle": {
        const p=JSON.parse(value);
        await request("/v1/workbench/workspaces/"+encodeURIComponent(p.ws)+"/test-identities/"+encodeURIComponent(p.id),{
          action:p.action,expected_version:p.version
        });
        notice(p.action==="disable"?"已停用测试身份，新取用已立即阻断。":"已恢复测试身份。");
        await runAction("test_identities","");
        return;
      }
      case "test_identity_bind": {
        const p=JSON.parse(value);
        await request("/v1/workbench/workspaces/"+encodeURIComponent(p.ws)+"/projects/"+encodeURIComponent(p.project)+"/test-identities",{
          action:"set_default",identity_id:p.id,is_default:true
        });
        notice("已将测试身份 "+p.alias+" 设为项目 "+p.project+" 默认身份。");
        await runAction("test_identities","");
        return;
      }
      case "assist_open": {
        const p=JSON.parse(value);
        notice("正在创建登录协助记录，请稍候…");
        const created=await request("/v1/workbench/runtime-assists",{
          task_id:p.task_id,activity_id:"browser_exploration",kind:"login",
          target_url:location.origin+"/workbench?workspace="+encodeURIComponent(p.workspace_id||workspaceId||"")+"#tasks",
          affected_summary:"需登录测试环境后继续执行剩余检查"
        });
        notice(created.merged?"已定位现有登录协助记录，请直接选择恢复方式。":"已就绪，请在下方选择「提供账号并继续」或「本机手动登录」。");
        await runAction("refresh",String(p.task_id));
        return;
      }
      case "assist_resolve": {
        const p=JSON.parse(value);
        if(p.mode==="manual_takeover"){
          platformDialog(
            "本机手动登录（仅限同机执行机）",
            "<p>仅适用于操作人与执行机部署在同一台桌面时；若执行机在远端，请改用「提供账号并继续」。提交后将派发续跑子任务，节点空闲时数秒内弹出隔离 Chrome 窗口等待您登录。</p>",
            "",
            "确认并派发续跑",
            async ()=>{
              const out=await request("/v1/workbench/runtime-assists/"+encodeURIComponent(p.id)+"/resolve",{
                expected_version:p.version,mode:"manual_takeover"
              });
              const childLabel=out.spawned_child_task_id?("TSK-"+String(out.spawned_child_task_id).padStart(4,"0")):"";
              const msg=out.drifted
                ? "检测到任务范围/策略已变更，已自动唤醒 Leader 重编规划。"
                : (out.wakeup_triggered
                    ? ("已切换为本机手动登录，并唤醒 Leader Agent（第 "+out.resumed_work_generation+" 代规划），将由 Leader 下发委派给 Worker 打开隔离登录窗口。")
                    : "已切换为本机手动登录（任务当前为暂停或无可唤醒规划，恢复任务后将自动接续）。");
              window.__specusAssistFeedback=window.__specusAssistFeedback||{};
              window.__specusAssistFeedback[String(p.task_id)]=msg;
              notice(msg);
              await runAction("refresh",String(p.task_id));
            }
          );
          return;
        }
        if(p.mode==="account_unified"){
          const ws=p.workspace_id||workspaceId;
          let eligible=[];
          try{
            const data=await request("/v1/workbench/workspaces/"+encodeURIComponent(ws)+"/test-identities");
            eligible=(data.items||[]).filter(it=>it.status==="active"&&(it.allowed_origins||[]).includes(p.target_origin));
          }catch(_){}
          const existingBlock=eligible.length
            ? '<div class="mb-3"><label class="form-label">选择已保存账号（可选，留空则使用下方新输入账号）</label>'+
              '<select class="form-select" name="identity_id"><option value="">— 输入新账号密码 —</option>'+
              eligible.map(it=>'<option value="'+esc(it.id)+'">'+esc(it.alias+" ("+it.username_masked+")")+'</option>').join("")+
              '</select></div>'
            : "";
          const body=existingBlock+
            '<div class="mb-2"><label class="form-label">登录账号</label><input class="form-control" name="username" autocomplete="off" placeholder="输入测试账号"></div>'+
            '<div class="mb-2"><label class="form-label">登录密码</label><input class="form-control" type="password" name="password" autocomplete="new-password" placeholder="输入登录密码（本机 DPAPI 加密，不进模型）"></div>'+
            '<div class="form-check mb-2"><input class="form-check-input" type="checkbox" name="save_for_reuse" value="1" id="ra-save-reuse" checked><label class="form-check-label" for="ra-save-reuse">顺便保存该账号供后续复用（自动命名，无需填别名）</label></div>';
          platformDialog("提供账号并继续任务","<p class='text-secondary small mb-2'>目标站点："+esc(p.target_origin||"—")+"。提交后将立即唤醒执行机继续执行任务。</p>",body,"提交并恢复任务",async form=>{
            const iid=(form.get("identity_id")||"").toString().trim();
            let out;
            if(iid){
              out=await request("/v1/workbench/runtime-assists/"+encodeURIComponent(p.id)+"/resolve",{
                expected_version:p.version,mode:"existing_identity",identity_id:iid
              });
            }else{
              const u=(form.get("username")||"").toString().trim();
              const pw=(form.get("password")||"").toString();
              if(!u||!pw){notice("请选择已有账号，或填写登录账号与密码。");return;}
              out=await request("/v1/workbench/runtime-assists/"+encodeURIComponent(p.id)+"/resolve",{
                expected_version:p.version,mode:"temporary_credential",
                username:u,password:pw,save_for_reuse:form.get("save_for_reuse")==="1"
              });
            }
            const childLabel=out.spawned_child_task_id?("TSK-"+String(out.spawned_child_task_id).padStart(4,"0")):"";
            const msg=out.drifted
              ? "检测到任务范围/策略已变更，已自动唤醒 Leader 重编规划。"
              : (out.wakeup_triggered
                  ? ("已提交账号并唤醒 Leader Agent（第 "+out.resumed_work_generation+" 代规划），将由 Leader 统筹并将账号交接契约下发给 Worker 技能执行登录与测试。")
                  : "已提交账号（任务当前为暂停或无可唤醒规划，恢复任务后将自动接续）。");
            window.__specusAssistFeedback=window.__specusAssistFeedback||{};
            window.__specusAssistFeedback[String(p.task_id)]=msg;
            notice(msg);
            await runAction("refresh",String(p.task_id));
          });
          return;
        }
        if(p.mode==="provide_material"||p.mode==="provide_decision"){
          const title=p.mode==="provide_material"?"补齐缺失材料并继续":"提交澄清答复并继续";
          platformDialog(title,"<p>提交后将自动唤醒规划节点以新代次接续执行。</p>",noteInput("补充内容或澄清结论"),"提交并恢复任务",async form=>{
            const out=await request("/v1/workbench/runtime-assists/"+encodeURIComponent(p.id)+"/resolve",{
              expected_version:p.version,mode:p.mode,note:form.get("note")
            });
            notice(out.wakeup_triggered?("已提交并唤醒第 "+out.resumed_work_generation+" 代规划续跑。"):"已提交协助内容。");
            await runAction("refresh",String(p.task_id));
          });
          return;
        }
        if(p.mode==="skip"){
          platformDialog("跳过需登录项","<p>跳过后将保留未覆盖说明并唤醒规划节点基于已有证据结案，绝不计为通过。</p>",noteInput("跳过说明"),"确认跳过并收口",async form=>{
            const out=await request("/v1/workbench/runtime-assists/"+encodeURIComponent(p.id)+"/resolve",{
              expected_version:p.version,mode:"skip",note:form.get("note")
            });
            notice(out.wakeup_triggered?("已跳过此项并唤醒第 "+out.resumed_work_generation+" 代规划收口。"):"已记录跳过说明并关闭该协助项。");
            await runAction("refresh",String(p.task_id));
          });
          return;
        }
        return;
      }
      case "reconcile_offline_exit": {
        const p=JSON.parse(value);
        platformDialog(
          "确认原节点已下线并核销",
          "<p>仅适用于原负责节点已永久离线或吊销的场景（若原节点仍在线，后端将拒绝操作）。核销后将释放占位并收敛任务状态，同时完整保留审计依据。</p>",
          noteInput("核销确认说明"),
          "确认核销",
          async form=>{
            const reason=(form.get("note")||"").toString().trim()||"已确认原执行节点下线，执行受控离线核销";
            await request("/v1/workbench/workspace-tasks/"+encodeURIComponent(p.task_id)+"/reconcile-offline-exit",{
              reason,expected_version:p.version||null
            });
            notice("已完成离线节点退出核销，任务状态已收敛。");
            await runAction("refresh",String(p.task_id));
          }
        );
        return;
      }
      case "direct_create": {
        const key=crypto.randomUUID();
        const spaces=canCreateIn();
        const activeSpace=workspaceId&&spaces.includes(workspaceId)?workspaceId:spaces[0];
        const projectOpts=[["","空间直属任务（不归属特定项目）"],
          ...(overview?.projects||[]).filter(p=>p.workspace_id===activeSpace&&p.status!=="inactive").map(p=>[p.id,p.name||p.id])];
        const projectSelect='<div class="mb-2"><label class="form-label" for="dialog-project">归属项目</label>'+
          '<select class="form-select" id="dialog-project" name="project">'+
          projectOpts.map(([v,l])=>'<option value="'+esc(v)+'">'+esc(l)+'</option>').join("")+'</select></div>';
        platformDialog("新建测试任务","",selectInput("workspace","工作空间",spaces) + projectSelect +
          noteInput("测试目标"),"创建任务", async form => {
          const chosenProject=form.get("project")||null;
          const task = await request("/v1/tasks",{workspace_id:form.get("workspace"),project_id:chosenProject,
            external_id:key,objective:form.get("note"),role_id:chosenProject?"test-leader":"test-worker"});
          await runAction("task",String(task.id));
        });
        return;
      }
      case "direct_release": {
        const task=scopedTask();
        platformDialog("冻结执行基线",terms([["归属版本",task.scope_version]]),
          formInput("build","目标构建") + formInput("environment","目标环境") + noteInput("判定依据"),"确认放行",
          async form => {
            const hash=await crypto.subtle.digest("SHA-256",new TextEncoder().encode("[]"));
            const manifest={assets:[], digest:Array.from(new Uint8Array(hash), x => x.toString(16).padStart(2,"0")).join("")};
            await request(taskScopeRoute(task.id)+"/release",{expected_scope_version:task.scope_version,
              target_build:form.get("build"),target_environment:form.get("environment"),expectation:form.get("note"),manifest});
            await refreshDirect();
          });
        return;
      }
      case "direct_transfer": {
        const task=scopedTask();
        const targets=overview.projects.filter(p => p.workspace_id===task.workspace_id && p.type==="iteration" &&
          workspaceAllows("task.transfer_in",p.workspace_id,p.id,"project",p.id)).map(p => p.id);
        if (!targets.length) return notice("当前身份没有获准接收的同空间迭代。");
        const key=crypto.randomUUID();
        platformDialog("申请转入同空间迭代",empty("平台将暂停新派发，已有执行需要独立停跑回执。"),
          selectInput("project","目标迭代",targets) + noteInput("转入原因"),"提交转入申请",async form => {
          await request("/v1/tasks/"+task.id+"/scope-transfers",{expected_scope_version:task.scope_version,
            target_project_id:form.get("project"),request_key:key,reason:form.get("note")});
          await refreshDirect();
        });
        return;
      }
      case "direct_complete": {
        const task=scopedTask();
        const transfer=directDetail.transfer;
        platformDialog("确认转入",terms([["目标迭代",transfer.target_project_id],["原归属版本",transfer.source_version]]),
          transfer.attempt_id ? noteInput("外部副作用核对引用") : empty("转入后按目标迭代重新冻结执行基线。"),
          "确认转入迭代", async form => {
            await request("/v1/tasks/"+task.id+"/scope-transfers/complete",{expected_scope_version:task.scope_version,
              request_key:transfer.request_key,reconciliation_reference:form.get("note")});
            await refreshDirect();
          });
        return;
      }
      case "direct_review":
      case "direct_decide": {
        const task=scopedTask();
        const decide=action==="direct_decide";
        const path=decide ? "/v1/workbench/workspace-reviews/"+value+"/decision" : taskScopeRoute(task.id)+"/reviews";
        platformDialog(decide?"登记独立审核":"发起独立审核","",
          formInput("attempt",decide?"Auditor 尝试编号":"Worker 尝试编号","number") +
          noteInput(decide?"审核意见":"审核目标"),decide?"确认审核通过":"创建审核任务",async form => {
          const id=Number(form.get("attempt"));
          const note=form.get("note");
          await request(path, decide?{auditor_attempt_id:id,decision:"approve",note}:{attempt_id:id,objective:note});
          await refreshDirect();
        });
        return;
      }
      case "direct_accept":
        return openWorkbenchReport("single",value);
      case "direct_report":
        return openWorkbenchReport("single",value,true);
      case "direct_section":
        directTab=value;
        displayDirect();
        $("#direct-records [aria-current='page']")?.focus();
        return;
      case "direct_evidence": {
        const [id,attempt,digest]=JSON.parse(value);
        const evidence=await request(taskScopeRoute(id)+"/attempts/"+attempt+"/evidence/"+encodeURIComponent(digest));
        dialogContent("原执行证据",terms([["任务",id],["尝试",attempt],["SHA-256",digest]])+jsonView(evidence)+close()); return;
      }
      case "project_report":
      case "project_reference": {
        const project=selectedProject();
        const base=projectBase(project);
        const create=action==="project_report";
        platformDialog(create?"建立迭代报告":"引用已归档任务","",
          create?formInput("build","迭代目标构建"):formInput("task","原热修复任务编号","number") +
          formInput("review","原归档审核编号","number"),create?"保存迭代报告":"加入冻结快照",async form => {
            if (create) await request(base+"/reports",{expected_previous_version:project.report_version||0,target_build:form.get("build")});
            else {
              const task=Number(form.get("task")), snapshot=Number(form.get("review"));
              const identity=await request("/v1/tasks/"+task+"/report-snapshots/review/"+snapshot+"/identity");
              await request(base+"/report-references",{expected_report_version:project.report_version,
                source_task_id:task,source_snapshot_id:snapshot,source_kind:"review",snapshot_digest:identity.digest,
                purpose:"prior_verification"});
            }
            await refreshOverview();
          });
        return;
      }
      case "task":
        if (!isSignedIn()) return notice(engineeringMode?"请提供访问凭据。":"请先登录。");
        if (!engineeringMode) {
          const query=taskSearch();
          const listContext=route()==="tasks" && workspaceId && overviewSearch===query &&
            overview?.tasks.some(task=>String(task.id)===String(value)) ? {
              task_list_space:workspaceId, task_list_rows:overview.tasks.length, task_list_focus:value
            } : {};
          location.assign(catalogUrl("task",{task:value,...(query?{q:query}:{}),...listContext}).href);
          return;
        }
        $("#receipt").value = value;
        currentView = "flow";
        location.hash = "task";
        await load(Number(value),true);
        return;
      case "project":
        if (!engineeringMode) {
          const project=overview?.projects.find(item=>selectKey(item)===value && item.workspace_id===workspaceId);
          if (project) {
            const query=projectSearch();
            location.assign(catalogUrl("project",{project:project.id,...(query?{project_q:query}:{})}).href);
          }
          return;
        }
        projectKey = value; projectView = null;
        location.hash = "iterations";
        display();
        await loadProject();
        return;
      case "more": await refreshOverview(Number(value)); return;
      case "mcp_tab": mcpTab = value; display(); return;
      case "ops_task": selected = Number(value); display(); return;
      case "restrict":
      case "revoke": {
        const grant = overview.grants.find(item => item.id === value);
        const revoke = action === "revoke";
        if (!grant || (revoke ? !["active","pending_connection","invalidated"].includes(grant.status) : grant.status!=="active")) return;
        const removed = revoke ? grant.actions : grant.actions.filter(item => !["task.read","task.list"].includes(item));
        platformDialog((revoke ? "撤销" : "缩减") + "「" + grant.client_id + "」的委托",terms([
          ["委托主体",overview.actor],["范围",[grant.workspace_id,grant.project_id].filter(Boolean).join(" / ")],
          ["失去的动作",removed.join("、")],["当前版本",grant.version]
        ]) + empty(revoke ? "撤销后，旧会话的下一次受控调用将被拒绝。" :
          "缩减后，仍可使用原有的查询权限，其他受控动作会被拒绝。"),
        noteInput(revoke ? "撤销原因" : "缩减原因"),revoke ? "确认撤销" : "确认缩减",async form => {
          await request("/v1/mcp/delegations/" + encodeURIComponent(grant.id) + (revoke ? "/revoke" : "/restrict-to-query"),
            {expected_version:grant.version,reason:form.get("note")});
          if (revoke) mcpTab = "history";
          await refreshOverview();
        });
        return;
      }
      case "confirm": {
        const item = overview.confirmations.find(row => row.id === Number(value));
        if (!item || item.status !== "pending") return;
        platformDialog("确认 MCP 请求",terms([["动作",item.action],["任务",item.task_id],
          ["业务版本",item.business_version],["输入摘要",item.input_sha256]]),noteInput("确认说明"),"确认",
          async form => {
            await writeNoContent("/v1/workbench/mcp-confirmations/" + item.id + "/confirm",
              {expected_input_sha256:item.input_sha256,reason:form.get("note")});
            await refreshOverview();
          });
        return;
      }
      case "withdraw": {
        const item = overview.publications.find(row => row.publication.id === Number(value));
        if (!item) return;
        const p = item.publication;
        platformDialog("撤回资产版本",terms([["资产",item.asset_id],["版本",item.version],["摘要",item.digest]]) +
          empty("撤回将阻止新选用，历史账本保留。"),noteInput("撤回原因"),"确认撤回",async form => {
          await request("/v1/workspaces/" + encodeURIComponent(item.workspace_id) + "/asset-revisions/" + p.revision_id + "/withdraw",
            {reason:form.get("note")});
          await refreshOverview();
        });
        return;
      }
      case "select": {
        const item = assetCatalog?.revisions.find(row => row.id === Number(value));
        if (!item?.selectable) return;
        const key = crypto.randomUUID();
        const project = assetCatalog.project;
        platformDialog("登记资产选版",terms([["项目",project],["资产",item.asset_id],
          ["版本",item.version],["摘要",item.digest]]),empty("选版记录将由协调端保存，用于后续放行。"),"确认选版",async () => {
          const chosen = await request(catalogBase(project) + "/" + item.id + "/select",{selection_key:key},catalogToken);
          notice("已登记选版 #" + chosen.id + " · " + chosen.asset_id + "@" + chosen.version);
        });
        return;
      }
      case "verify_asset": {
        const item = assetCatalog?.revisions.find(row => row.id === Number(value));
        if (!item || item.state !== "validated") return;
        const project = assetCatalog.project;
        platformDialog("登记资产适用性",terms([["目标项目",project],["资产",item.asset_id],["版本",item.version]]),
          '<label class="platform-label" for="catalog-applicable">适用性结论</label><select id="catalog-applicable" name="applicable" required>' +
          '<option value="">选择实际结论</option><option value="yes">适用</option><option value="no">不适用</option></select>' +
          noteInput("适用性证据引用"),"保存适用性",async form => {
            await request(catalogBase(project) + "/" + item.id + "/verify",{
              applicable:form.get("applicable") === "yes",reference:form.get("note")
            },catalogToken);
            assetCatalog = {project,revisions:await request(catalogBase(project),undefined,catalogToken)};
            display();
          });
        return;
      }
      case "reconcile": {
        const row = currentRow();
        const item = row && effectiveDeliveries(row).find(entry => entry.id === Number(value));
        if (!item || item.state !== "unknown" || !active.actor.can_control) return;
        platformDialog("登记外部查证结果",terms([["原投递",item.id],["渠道",label(item.channel)],
          ["外部目标",item.destination_ref],["当前代次",item.generation]]) +
          empty("先在外部系统核对送达事实。确认未送达后，这条原投递才可补发。"),
          '<label class="platform-label" for="receipt-outcome">查证结论</label><select id="receipt-outcome" name="state" required>' +
          '<option value="">选择实际外部结果</option><option value="failed">已查证未送达</option><option value="delivered">查到送达回执</option></select>' +
          '<label class="platform-label space-top" for="external-receipt">送达回执编号（已送达时填写）</label>' +
          '<input id="external-receipt" name="external_reference" maxlength="512">' +
          noteInput("外部查询记录或证据引用"),"保存查证结果",async form => {
            const state = form.get("state");
            await request("/v1/deliveries/" + item.id + "/record-reconciliation", {channel:item.channel,
              generation:item.generation,state,detail:form.get("note"),
              external_reference:state === "delivered" ? form.get("external_reference") : null});
            await load(active.task.task.id,false);
          });
        return;
      }
      case "schedule": {
        const demand = active?.demand_delivery;
        if (!active?.actor?.can_accept || demand?.state !== "done" || !demand.report_digest) return;
        const key = crypto.randomUUID();
        platformDialog("安排归档后的独立重测",terms([["原报告摘要",demand.report_digest]]) +
          empty("按原报告中的冻结版本重新派发，重测结果独立记录。"),
          '<label class="platform-label" for="repeat-first">首次执行时间</label><input id="repeat-first" name="start" type="datetime-local" required>' +
          '<label class="platform-label space-top" for="repeat-interval">间隔（秒）</label><input id="repeat-interval" name="interval" type="number" min="1" max="31536000" required>',
          "保存重测计划", async form => {
            await request("/v1/tasks/" + demand.task_id + "/group-repeat-plans",{
              report_digest:demand.report_digest,plan_key:key,
              first_due_at:Math.floor(new Date(form.get("start")).valueOf()/1000),
              interval_seconds:Number(form.get("interval")),
            });
            await loadRepeats();
          });
        return;
      }
    }
  }

  async function writeNoContent(path, body) {
    await request(path,body);
  }
  function delegatedTaskIds(raw) {
    const parts=raw.trim().split(/[，,\s]+/).map(Number);
    if(parts.some(id=>!Number.isSafeInteger(id)||id<=0)) throw new Error("请输入有效的任务编号。");
    return [...new Set(parts)];
  }
  function showTemporaryPassword(result) {
    dialogContent("临时密码",terms([["账号",result.username],["有效期至",timestamp(result.expires_at)]])+
      '<p class="mb-2">临时密码仅在此处显示一次。请通过可信私密渠道交给本人。</p>'+
      '<label class="form-label" for="issued-temp-password">临时密码</label>'+
      '<input class="form-control" id="issued-temp-password" readonly autocomplete="off">'+
      '<div class="cluster space-top">'+close()+'</div>');
    $("#issued-temp-password").value=result.temporary_password;
    dialog.addEventListener("close",()=>$("#issued-temp-password")?.remove(),{once:true});
  }
  function showInvitation(result) {
    dialogContent("一次性开通码",terms([["账号",result.username],["开通码",result.activation_code],
      ["到期",timestamp(result.expires_at)]]) +
      empty("通过组织认可的私密渠道交给已核验的本人。此码仅在这里显示一次。") +
      '<div class="cluster">'+btn("返回账户管理","platform_account_list","")+close()+'</div>');
  }
  const catalogBase = project => "/v1/asset-catalog/projects/" + encodeURIComponent(project) + "/revisions";

  $("#load-overview").addEventListener("click", async () => {
    if (writePending) return;
    const input = $("#credential");
    if (engineeringMode && input.value.trim()) {
      ++epoch; active = null; selected = null; clearContext();
      bearer = input.value.trim(); input.value = "";
      render();
    }
    if (!isSignedIn()) {
      if (engineeringMode) input.focus();
      return notice(engineeringMode?"请输入访问凭据。":"请先登录。");
    }
    location.hash = "workspaces";
    try { await refreshOverview(); notice(); }
    catch (error) { clearContext(); display(); notice(error.message); }
  });

  $("#launch").addEventListener("submit", () => {
    if (writePending || !anchorId()) return;
    if (engineeringMode && $("#credential").value.trim()) clearContext();
    if (!location.hash || route() !== "task") location.hash = "task";
  }, true);

  document.addEventListener("workbench-task-loaded", () => {
    display();
    if (!overview) refreshOverview().catch(() => {});
    const task=scopedTask();
    if(projectsTaskScopeMismatch(task)) return;
    if (!engineeringMode && task?.workspace_id && task.workspace_id!==workspaceId) {
      workspaceId=task.workspace_id; resetWorkspaceViews();
      const url=new URL(location.href); url.searchParams.set("workspace",workspaceId); history.replaceState(null,"",url);
      refreshOverview().catch(error=>notice(error.message));
    }
    loadDirect();
  });
  document.addEventListener("workbench-disconnected", () => { clearContext(); display(); });
  window.addEventListener("popstate",restoreConversationHistoryScope);
  window.addEventListener("hashchange", event => {
    reloadedSidebarHash=null;
    settingsEditor=null;
    recordGeneration++;
    const before=new URL(event.oldURL), after=new URL(event.newURL);
    if(before.hash==="#execution-nodes"&&!executionNodeRoute()) executionNodeState=null;
    if(executionNodeRoute()) void loadExecutionNodes();
    if (before.hash==="#conversations" && route()!=="conversations") clearConversations();
    if (route()==="conversations" && isSignedIn() && !restoreConversationHistoryScope()) loadConversations();
    if (isMasterAttributionRoute()) {
      const target=masterAttributionTarget();
      if (target) void loadMasterAttribution();
      else {
        void loadMasterAttributionList();
        const [,key,ordinal]=before.hash.split("/");
        if (/^[0-9a-f]{64}$/.test(key??"") && /^\d+$/.test(ordinal??"")) {
          requestAnimationFrame(()=>document.getElementById(masterItemId(key,ordinal))?.focus({preventScroll:true}));
        }
      }
    }
    if(scopePages.includes(before.hash.slice(1)) || scopePages.includes(route())){
      scopeCatalog=null;
      scopeCatalogGeneration++;
      if(dialog.open && dialog.dataset.projectWorkspace) dialog.close();
    }
    const operationsHashes=["#operations","#operations/topology"];
    const fromRecord=operationsHashes.includes(before.hash)||before.hash==="#delivery";
    const sameOperations=operationsHashes.includes(before.hash)&&operationsHashes.includes(after.hash);
    if ((fromRecord || isRecordRoute()) && !sameOperations && before.hash!==after.hash && before.search===after.search) {
      for (const key of ["record","record_workspace","return_focus","return_scroll","return_rows","topology_rows"]) after.searchParams.delete(key);
      for (const key of recordFilterKeys) after.searchParams.delete("filter_"+key);
      history.replaceState(history.state,"",after);
    }
    recordQuery=isRecordRoute()?recordFiltersFromUrl(new URLSearchParams(location.search)):{};
    clearInactiveDetail();
    display();
    requestAnimationFrame(focusAfterSidebarNavigation);
    if (isSignedIn() && !engineeringMode &&
        (route()==="mcp" || overviewUnmapped!==(route()==="unmapped") || overviewSearch!==taskSearch() || overviewTaskCreatedSort!==activeTaskCreatedSort())) {
      refreshOverview().then(restoreTaskListContext).catch(error=>notice(error.message));
    } else restoreTaskListContext().catch(error=>notice(error.message));
    if (isSignedIn() && !engineeringMode && route()==="workspaces" && overview && !overviewUnmapped && !overviewSearch) loadSummary();
    if (route()!=="workspaces") clearSummary();
    if (route() === (engineeringMode?"iterations":"project")) loadProject().catch(error => notice(error.message));
    if(!engineeringMode&&route()==="assets"&&isSignedIn()) void loadKnowledgeView();
    if (!engineeringMode && isSignedIn() && projectsFeature(route())) void loadProjectsFeature();
    if (!engineeringMode && isSignedIn() && route()==="task") {
      const id=existingId(new URLSearchParams(location.search).get("task"));
      if (id && scopedTask()?.id!==id) {
        $("#receipt").value=id;
        load(id,true).catch(error=>notice(error.message));
      }
    }
    if (!engineeringMode && isRecordRoute()) { recordView=null; recordDetail=null; recordProblem=""; loadRecords().catch(error=>notice(error.message)); }
    if (scopePages.includes(route())) loadScopeAdmin().catch(error=>notice(error.message));
    if (["access","members","administration-admins"].includes(route())) loadMembership().catch(error=>notice(error.message));
    if (route().startsWith("administration") && !administrationAccounts) {
      runAction("account_list","").catch(error=>notice(error.message));
    }
  });

  document.addEventListener("click", event => {
    const rowAction = !event.target.closest('button,a,input,select') &&
      event.target.closest(':is(.task-group,.project-list) tbody tr')?.querySelector('[data-action^="platform_"]');
    const target = event.target.closest('[data-action^="platform_"]') || rowAction;
    if (!target || writePending) return;
    runAction(target.dataset.action.slice("platform_".length),target.dataset.value).catch(error => notice(error.message));
  });
  region.addEventListener("keydown", event => {
    const tab=event.target.closest('#user-administration [role="tab"]');
    if (!tab || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const tabs=[...tab.parentElement.querySelectorAll('[role="tab"]')];
    const position=tabs.indexOf(tab);
    const target=event.key==="ArrowRight"?tabs[(position+1)%tabs.length]:
      event.key==="ArrowLeft"?tabs[(position+tabs.length-1)%tabs.length]:
      event.key==="Home"?tabs[0]:event.key==="End"?tabs.at(-1):event.key===" "?tab:null;
    if (!target) return;
    event.preventDefault();
    target.focus({preventScroll:true});
    target.click();
  });
  function filterAccessRows(event) {
    if (!["access-filter","scope-user_state","scope-user_scope"].includes(event.target.id)) return;
    const query=$("#access-filter").value.trim().toLocaleLowerCase();
    const status=$("#scope-user_state")?.value;
    const workspace=$("#scope-user_scope")?.value;
    const rows=[...region.querySelectorAll("#access-results tbody tr")];
    for (const row of rows) {
      const user=accessData?.users.find(u=>u.username===row.cells[1]?.textContent);
      const inSpace=!workspace||accessData.assignments.some(a=>a.principal_id===user?.principal_id&&!a.revoked_at&&
        accessData.roles.some(r=>r.id===a.role_id&&r.workspace_id===workspace));
      row.hidden=!row.textContent.toLocaleLowerCase().includes(query)||Boolean(status&&row.cells[2]?.textContent!==status)||!inSpace;
    }
    $("#access-empty-result").hidden=rows.length===0||rows.some(row=>!row.hidden);
  }
  document.addEventListener("input",filterAccessRows);
  document.addEventListener("change",filterAccessRows);
  function filterMcpRows(event) {
    if (!["mcp-filter-client","scope-mcp_filter_scope","scope-mcp_filter_status"].includes(event.target.id)) return;
    const query=$("#mcp-filter-client").value.trim().toLocaleLowerCase();
    const scope=$("#scope-mcp_filter_scope").value;
    const state=$("#scope-mcp_filter_status").value;
    const rows=[...region.querySelectorAll("#mcp-filter-results tbody tr")];
    for (const row of rows) {
      row.hidden=!row.cells[0].textContent.toLocaleLowerCase().includes(query)||
        Boolean(scope&&row.cells[1].textContent!==scope)||
        Boolean(state&&row.cells[4].querySelector("[data-state]")?.dataset.state!==state);
    }
    $("#mcp-filter-empty").hidden=rows.length===0||rows.some(row=>!row.hidden);
  }
  document.addEventListener("input",filterMcpRows);
  document.addEventListener("change",filterMcpRows);

  let taskSearchPending=false;
  let recordFilterPending=false;

  function submitState(button, pending) {
    if (!button) return;
    button.disabled=pending;
    button.setAttribute("aria-busy",String(pending));
  }

  async function searchTasks(query) {
    const url=new URL(location.href);
    clearTaskListContext(url);
    if (query) url.searchParams.set("q",query);
    else url.searchParams.delete("q");
    history.replaceState(null,"",url);
    notice();
    display();
    await refreshOverview();
    await restoreTaskListContext();
  }

  region.addEventListener("submit", async event => {
    if (event.target.id==="master-attribution-locate") {
      event.preventDefault();
      const fields=new FormData(event.target);
      const intakeKey=String(fields.get("intake_key")??"").trim();
      const ordinal=Number(fields.get("ordinal"));
      if (!intakeKey || !Number.isSafeInteger(ordinal) || ordinal<1) return;
      location.hash=masterItemLink(intakeKey,ordinal,false);
      return;
    }
    if (["master-attribution-actions","master-attribution-proposal"].includes(event.target.id)) {
      event.preventDefault();
      await submitMasterAttribution(event.target,event.submitter);
      return;
    }
    if (event.target.id==="master-release-actions") {
      event.preventDefault();
      await submitMasterRelease(event.target,event.submitter);
      return;
    }
    if (event.target.id==="conversation-filter") {
      event.preventDefault();
      const action=event.submitter?.value || "search";
      const data=new FormData(event.target);
      let cursors=conversationList.cursors;
      if (action==="next" && conversationList.result?.next?.cursor) cursors=[...cursors,conversationList.result.next.cursor];
      if (action==="previous" && cursors.length>1) cursors=cursors.slice(0,-1);
      if (["search","clear","refresh"].includes(action)) cursors=[null];
      const selected=event.target.elements.workspace.value;
      const parsed=action==="clear"?emptyConversationFilters():Object.fromEntries(conversationFilterKeys.map(key=>
        [key,key==="workspace"?(selected==="__no_scope"?null:selected):String(data.get(key)??"").trim()]));
      const from=conversationLocalTime(parsed.from), to=conversationLocalTime(parsed.to);
      const issue=!conversationTaskNumber(parsed.task_id)?["task_id","请输入有效任务号，例如 TSK-0012、12 或 UUID。"]:
        !conversationCaseNumber(parsed.case_id||"")?["case_id","请输入有效受理号，例如 REQ-0005 或 UUID。"]:
        parsed.from && (!Number.isSafeInteger(from)||from<0)?["from","请输入有效开始时间。"]:
        parsed.to && (!Number.isSafeInteger(to)||to<0||from>to)?["to","结束时间不能早于开始时间。"]:null;
      if(issue) {
        const feedback=$("#conversation-filter-error");
        feedback.hidden=false;
        feedback.textContent=issue[1];
        event.target.elements.namedItem(issue[0]).focus();
        return;
      }
      if(conversationFilterKeys.some(key=>parsed[key]!==conversationList[key])) cursors=[null];
      const focusId=document.activeElement?.id==="conversation-query" ? "conversation-query" : event.submitter?.id;
      loadConversations({...parsed,cursors},focusId);
      return;
    }
    if (event.target.id==="test-project-search") {
      event.preventDefault();
      const query=event.submitter?.name==="clear"?"":String(new FormData(event.target).get("project_q")||"").trim();
      history.replaceState(null,"",catalogUrl("iterations",query?{project_q:query}:{}));
      display();
      $("#test-project-query")?.focus();
      return;
    }
    if (event.target.id==="test-task-search") {
      event.preventDefault();
      if (taskSearchPending) return;
      taskSearchPending=true;
      try { await searchTasks(String(new FormData(event.target).get("q") || "").trim()); }
      catch (error) { notice(error.message); }
      finally {
        taskSearchPending=false;
        if (route()==="tasks") {
          display();
          focusTaskSearch();
        }
      }
      return;
    }
    if (event.target.id === "platform-account-search") {
      event.preventDefault();
      accountSearch=String(new FormData(event.target).get("q")||"").trim();
      administrationAccounts=null;
      try {
        await runAction("account_list","");
        $("#platform-account-query")?.focus();
      } catch(error){notice(error.message);}
      return;
    }
    if (event.target.id === "records-filter") {
      event.preventDefault();
      if (recordFilterPending) return;
      recordFilterPending=true;
      submitState(event.submitter,true);
      if (event.submitter) event.submitter.textContent="查询中…";
      delete event.target.dataset.dirty;
      recordQuery=Object.fromEntries([...new FormData(event.target)].filter(([,value])=>value));
      const url=new URL(location.href);
      persistedRecordFilters(url);
      url.searchParams.delete("record");
      url.searchParams.delete("record_workspace");
      history.replaceState(null,"",url);
      try { await loadRecords(); } catch(error) { notice(error.message); }
      finally {
        recordFilterPending=false;
        const submit=$("#records-filter button[type=submit]");
        submitState(submit,false);
        if (submit) submit.textContent="查询记录";
      }
      return;
    }
    if (event.target.id === "settings-editor") {
      event.preventDefault();
      if (!settingsEditor || writePending) return;
      const editor = settingsEditor;
      const submit=event.submitter;
      writePending=true;
      if (submit) submit.disabled=true;
      $("#settings-error").textContent="";
      try { await editor.operation(new FormData(event.target)); }
      catch(error) { const feedback=$("#settings-error"); if (feedback && editor===settingsEditor) feedback.textContent=error.message; }
      finally { writePending=false; if (submit) submit.disabled=false; }
      return;
    }
    if (event.target.id !== "platform-catalog" || writePending) return;
    event.preventDefault();
    const form = new FormData(event.target);
    const project = String(form.get("project")).trim();
    const token = engineeringMode ? String(form.get("token")).trim() || catalogToken : "";
    const ticket = ++catalogGeneration;
    try {
      const revisions = await request(catalogBase(project),undefined,token);
      if (ticket !== catalogGeneration) return;
      catalogToken = token; assetCatalog = {project,revisions}; display(); notice();
    } catch (error) {
      if (ticket === catalogGeneration) notice(error.message);
    }
  });

  region.addEventListener("input", event => {
    if (event.target.form?.id==="records-filter") event.target.form.dataset.dirty="true";
  });
  region.addEventListener("change", event => {
    if (event.target.id==="master-proposal-kind") {
      const form=event.target.form;
      for (const [name,show] of [["project_id",event.target.value!=="direct"],["project_name",event.target.value==="create"]]) {
        const input=form.elements[name];
        input.parentElement.hidden=!show;
        input.disabled=!show;
        input.required=show;
      }
    }
    if (event.target.form?.id==="records-filter") event.target.form.dataset.dirty="true";
    if (event.target.matches('#records-filter select[name="workspace_id"]')) {
      event.target.form.elements.project_id.innerHTML=recordProjectOptions(event.target.value,"");
    }
  });

  dialog.addEventListener("submit", async event => {
    if (!modal?.platform) return;
    event.stopImmediatePropagation();
    event.preventDefault();
    if (writePending) return;
    const operation = modal.operation;
    const submit = event.submitter;
    writePending = true;
    submitState(submit,true);
    try {
      const shouldClose=await operation(new FormData(event.target));
      if (shouldClose!==false) dialog.close();
    } catch (error) {
      $("#dialog-error").textContent = error.message;
    } finally {
      writePending = false;
      submitState(submit,false);
    }
  }, true);

  async function openAccountSession(identity) {
    accountIdentity=identity;
    clearInactiveDetail();
    render();
    display();
    if (identity.password_change_required || emailLink) return;
    await refreshOverview();
    await restoreTaskListContext();
    if (route().startsWith("administration")) await runAction("account_list","");
    if (scopePages.includes(route())) await loadScopeAdmin();
    if (["access","members","administration-admins"].includes(route())) await loadMembership();
    if (isRecordRoute()) await loadRecords();
    if (executionNodeRoute()) await loadExecutionNodes();
    if (route()==="conversations") await loadConversations();
    if (isMasterAttributionRoute()) await loadMasterAttribution();
    const id=anchorId();
    if (id && route()==="task") await load(id,true);
    focusAfterSidebarNavigation();
  }

  if (!engineeringMode) {
    window.addEventListener("pagehide",()=>{
      if(route()==="project-workbench"){
        if(projectsView?.loading) projectsView=null;
        abortAgentViewReads();
      }
      if (route()==="conversations") {
        clearConversations();
        display();
      }
    });
    window.addEventListener("pageshow",event=>{
      if (!event.persisted) return;
      focusTaskSearch();
      if(route()==="task"||route()==="project-workbench") restoreProjectLinkFocus(route()==="task"?app:region);
      if(route()==="project-workbench") void loadProjectsFeature();
      if (route()==="conversations" && isSignedIn()) loadConversations();
    });
    document.addEventListener("visibilitychange",()=>{
      if (document.visibilityState==="visible" && route()==="conversations" && isSignedIn()) loadConversations();
    });
    const accountForms = ["login","recover","activate","reset","verify","change"];
    const accountLinks = [...document.querySelectorAll("[data-account-view]")];
    const reveal=$("#account-login .auth-reveal");
    const loginPassword=$("#account-password");
    function showLoginPassword(visible) {
      loginPassword.type=visible?"text":"password";
      reveal.setAttribute("aria-pressed",String(visible));
      reveal.setAttribute("aria-label",visible?"隐藏密码":"显示密码");
      reveal.textContent=visible?"隐藏":"显示";
    }
    reveal.addEventListener("click",()=>showLoginPassword(loginPassword.type==="password"));
    let mailAvailable = false;
    const mailReady = request("/v1/workbench/auth/mail-status").then(status=>{
      mailAvailable=Boolean(status.email_available);
    }).catch(()=>{}).finally(()=>{
      $("#recover-send").disabled=!mailAvailable;
      $("#mail-status-help").textContent=mailAvailable ? "" : "本环境尚未配置邮件服务，请联系账户管理员重置。";
    });
    function showAccount(view, focus=true) {
      showLoginPassword(false);
      for (const name of accountForms) {
        const element=$("#account-"+name);
        if (name!==view) element.reset();
        element.hidden=name!==view;
      }
      for (const link of accountLinks) {
        link.hidden=view==="change" || (view==="login" ? link.dataset.accountView==="login" : link.dataset.accountView!=="login");
      }
      $("#invite-footer").hidden=view!=="login";
      if (focus) $("#account-"+view).querySelector("input,button")?.focus();
      notice();
    }
    function showLogin(message) {
    document.title=workbenchTitle;
      emailLink=null;
      resetSession();
      showAccount("login");
      notice(message);
    }
    accountLinks.forEach(link=>link.addEventListener("click",()=>{
      if (link.dataset.accountView==="login" && emailLink) return showLogin("");
      showAccount(link.dataset.accountView);
    }));
    $("#cancel-temporary").addEventListener("click",async()=>{
      try {
        await request("/v1/workbench/auth/logout",{});
        showLogin("临时会话已结束。需要新的临时密码时请联系管理员。");
      } catch(error) { notice(error.message); }
    });
    $("#account-email").addEventListener("click",async()=>{
      await mailReady;
      const current=accountIdentity?.verified_email;
      const summary='<section class="workbench-account-email">'+terms([["已验证邮箱",current || "尚未绑定"]])+'</section>';
      if (!mailAvailable) {
        dialogContent("账户邮箱",summary+empty("本环境尚未配置邮件服务。需要重置密码时，请联系账户管理员。")+close());
        return;
      }
      platformDialog("账户邮箱",summary+empty("确认当前密码后，验证链接将发往你输入的邮箱。"),
        '<label class="form-label" for="bind-email">邮箱</label><input class="form-control" id="bind-email" type="email" name="email" maxlength="254" required autocomplete="email">'+
        '<label class="form-label" for="bind-email-password">当前密码</label><input class="form-control" id="bind-email-password" type="password" name="password" maxlength="1024" required autocomplete="current-password">',
        "发送验证链接",async form=>{
          const input=Object.fromEntries(form);
          $("#bind-email-password").value="";
          try { await request("/v1/workbench/auth/email/bind",input); }
          catch(error) {
            if (error.status===401) throw new Error("当前密码不正确，或尝试过多。请核对后稍后重试。");
            if (error.status===503) throw new Error("邮件暂时无法发送，请稍后重试。");
            throw error;
          }
          notice("请到邮箱打开验证链接。已有待验证链接时，请使用原邮件。");
        });
    });
    const endpoints={login:"login",recover:"email/request-reset",activate:"activate",reset:"email/reset",verify:"email/verify",change:"change-temporary-password"};
    for (const [operation,endpoint] of Object.entries(endpoints)) {
      $("#account-"+operation).addEventListener("submit",async event=>{
        event.preventDefault();
        const form=event.target;
        const payload=Object.fromEntries(new FormData(form));
        const password=form.querySelector('input[name="password"]');
        const confirm=form.querySelector('input[id$="-confirm"]');
        if (confirm && confirm.value!==payload.password) {
          notice("两次输入的密码不一致。","error");
          confirm.focus();
          return;
        }
        if (operation==="reset" || operation==="verify") {
          if (!emailLink || emailLink.view!==operation) return notice("链接无效，请使用邮件中的原始链接。","error");
          payload.token=emailLink.token;
        }
        const submit=event.submitter || form.querySelector('button[type="submit"]');
        if (submit?.disabled) return;
        const submitLabel=submit?.textContent;
        submitState(submit,true);
        if (submit) submit.textContent=operation==="login"?"登录中…":"提交中…";
        if (password) password.value="";
        if (confirm) confirm.value="";
        if (operation==="login") showLoginPassword(false);
        try {
          const result=await request("/v1/workbench/auth/"+endpoint,payload);
          if (operation==="login") {
            await openAccountSession(result);
            if (result.password_change_required) showAccount("change");
          } else if (operation==="activate") {
            showLogin("密码已设置，请使用账号和密码登录。");
          } else if (operation==="recover") {
            notice("如果该邮箱已验证且可以接收邮件，你将收到一封重置邮件。");
          } else {
            showLogin(operation==="verify" ? "邮箱已验证，可以用于找回密码。" : "新密码已设置，请重新登录。");
          }
        } catch(error) {
          if (error.status===429) notice("操作太频繁，请稍后再试。","error");
          else if (error.status===401) notice({
            login:"登录失败，请核对账号、密码或临时密码有效期。",
            activate:"开通码无效或已过期，请联系管理员。",
            reset:"链接无效、已使用或已过期，请重新申请。",
            verify:"链接无效、已使用或已过期。",
            change:"临时会话已失效，请联系管理员。"
          }[operation] || "无法完成操作，请稍后重试。","error");
          else if (error.status===400 && (operation==="change" || operation==="reset")) notice("新密码至少 15 个字符，且须与原密码不同。","error");
          else notice(error.message,"error");
        } finally {
          submitState(submit,operation==="recover" && !mailAvailable);
          if (submit) {
            submit.removeAttribute("aria-busy");
            submit.textContent=submitLabel;
          }
        }
      });
    }
    addEventListener("pagehide",()=>$("#issued-temp-password")?.remove());
    addEventListener("hashchange",()=>{
      if (readEmailLink()) {
        render();
        display();
        showAccount(emailLink.view);
      }
    });
    if (emailLink) showAccount(emailLink.view);
    else request("/v1/workbench/auth/session").then(async identity=>{
      await openAccountSession(identity);
      if (identity.password_change_required) showAccount("change");
    }).catch(error=>{if (error.status!==401) notice(error.message);});

  }

  display();
})();

