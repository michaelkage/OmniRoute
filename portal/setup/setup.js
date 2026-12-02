const API = document.querySelector('meta[name="control-plane"]').content.replace(/\/$/, "");
const $ = (id) => document.getElementById(id);
let plan = null;
let renderResources = [];
let neonResources = [];
const cookieValue = (name) => document.cookie.split("; ").find((part) => part.startsWith(name + "="))?.split("=").slice(1).join("=") || "";
function csrf() { return decodeURIComponent(cookieValue("__Host-omni_csrf")); }
function status(id, message, kind = "") { const node=$(id); node.textContent=message; node.className="status"+(kind?" "+kind:""); }
async function api(path, options = {}) {
  const headers = new Headers(options.headers || {});
  if (options.body) headers.set("Content-Type","application/json");
  if (options.method && options.method !== "GET") headers.set("X-CSRF-Token",csrf());
  const response = await fetch(API+path,{...options,headers,credentials:"include",cache:"no-store"});
  const data = await response.json().catch(()=>({}));
  if (!response.ok) throw new Error(data.error || `Control plane returned HTTP ${response.status}`);
  return data;
}
function showWorkspace(user) {
  $("workspace").classList.remove("hidden"); $("deploy").classList.remove("hidden");
  $("login").classList.add("hidden"); $("logout").classList.remove("hidden");
  $("authState").textContent="Connected"; $("identity").textContent=`Signed in as @${user.githubLogin}. Provider access is managed separately.`;
}
async function loadResources(provider) {
  const result=await api(`/api/connections/${provider}/resources`);
  if(provider==="render"){
    renderResources=result.resources;
    $("renderWorkspace").innerHTML='<option value="">Select a Render workspace</option>'+renderResources.map(x=>`<option value="${escapeHtml(x.id)}">${escapeHtml(x.name)}</option>`).join("");
  } else if(provider==="neon"){
    neonResources=result.resources;
    $("neonProject").innerHTML='<option value="">Select an existing Neon project</option>'+neonResources.map(x=>`<option value="${escapeHtml(x.id)}">${escapeHtml(x.name)} · ${escapeHtml(x.region||"")}</option>`).join("");
  } else {
    $(provider+"Status").textContent=`Connected. Discovered ${result.resources.length} existing resources. This provider is available for discovery; its deployment preset is not enabled yet.`;
  }
}
function escapeHtml(value) { return String(value??"").replace(/[&<>"']/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c])); }
async function connect(provider) {
  const input=$(provider+"Token"), button=$("connect"+(provider==="render"?"Render":"Neon"));
  const label=$(provider+"Status");
  if(!input.value.trim()) return status(provider+"Status","Paste the provider API key first.","error");
  button.disabled=true; label.textContent="Validating provider access…";
  try {
    const result=await api("/api/connections",{method:"POST",body:JSON.stringify({provider,apiToken:input.value.trim()})});
    input.value="";
    label.textContent=`Connected: ${result.connection.account_label}. ${result.resources} resources discovered.`;
    await loadResources(provider);
  } catch(error) { label.textContent=error.message; }
  finally { button.disabled=false; }
}
async function createPlan() {
  $("makePlan").disabled=true; plan=null; $("confirm").classList.add("hidden");
  status("deployStatus","Validating selected resources and generating an approval plan…");
  try {
    const createNeonProject=$("createNeon").checked;
    const body={
      templateId:"render-neon",
      renderOwnerId:$("renderWorkspace").value,
      createNeonProject,
      neonProjectId:createNeonProject?null:$("neonProject").value,
      neonProjectName:$("neonProjectName").value.trim(),
      neonRegionId:$("neonRegion").value.trim(),
      serviceName:$("serviceName").value.trim(),
      branch:$("branch").value.trim()
    };
    const result=await api("/api/deployments/plan",{method:"POST",body:JSON.stringify(body)});
    plan=result.plan;
    $("plan").classList.remove("hidden");
    $("plan").innerHTML=`<strong>Review before approval</strong><ul>${plan.actions.map(a=>`<li><b>${escapeHtml(a.action)}</b> ${escapeHtml(a.provider)}: ${escapeHtml(a.resource)}</li>`).join("")}</ul><p>Permissions: ${plan.permissions.map(escapeHtml).join("; ")}</p><p class="warning">Limitations: ${(plan.limitations||[]).map(escapeHtml).join("; ")}</p><p>Expires: ${escapeHtml(new Date(plan.expiresAt).toLocaleString())}</p><p>No existing database or service will be deleted.</p>`;
    $("confirm").classList.remove("hidden");
    status("deployStatus","Plan ready. Review the actions and permissions, then explicitly approve.");
  } catch(error) { status("deployStatus",error.message,"error"); }
  finally { $("makePlan").disabled=false; }
}
async function monitorDeployment(id) {
  try {
    const {deployment}=await api(`/api/deployments/${id}`);
    const statusLabel=deployment.resources?.deployStatus || deployment.state;
    if(deployment.state==="completed") {
      status("deployStatus",`Deployment is live and passed /api/health. ${deployment.resources?.applicationUrl||""}`,"success");
      if(deployment.resources?.applicationUrl) $("deployStatus").insertAdjacentHTML("beforeend",` <a href="${escapeHtml(deployment.resources.applicationUrl)}" target="_blank" rel="noopener noreferrer">Open app</a>`);
      return;
    }
    if(deployment.state==="failed") return status("deployStatus",`Deployment failed: ${deployment.error_code||statusLabel}. Review the Render deploy logs.`,"error");
    status("deployStatus",`Deployment ${id}: ${statusLabel}. Waiting for Render build and application health check…`);
    setTimeout(()=>monitorDeployment(id),10000);
  } catch(error) { status("deployStatus",error.message,"error"); }
}
async function confirmPlan() {
  if(!plan) return;
  $("confirm").disabled=true;
  status("deployStatus","Provisioning Neon and creating the Render service…");
  try {
    const result=await api("/api/deployments",{method:"POST",headers:{"Idempotency-Key":crypto.randomUUID().replaceAll("-","")},body:JSON.stringify({planId:plan.id,confirmationToken:plan.confirmationToken})});
    const d=result.deployment;
    let initialPassword="";
    try { initialPassword=(await api(`/api/deployments/${d.id}/initial-password`,{method:"POST",body:"{}"})).initialPassword; } catch {}
    $("confirm").classList.add("hidden");
    if(initialPassword) {
      $("plan").classList.remove("hidden");
      $("plan").insertAdjacentHTML("beforeend",`<p><strong>Initial owner password (shown once)</strong></p><code class="password">${escapeHtml(initialPassword)}</code><p>Save this password now. It is not stored in plaintext and cannot be revealed again.</p>`);
    }
    status("deployStatus",`Deployment ${d.id} is ${d.state}. Neon project: ${d.projectId}. Render service: ${d.renderServiceId||"creation requested"}.`,"success");
    monitorDeployment(d.id);
  } catch(error) { status("deployStatus",error.message,"error"); $("confirm").disabled=false; }
}
async function enrollLocalAgent() {
  const button=$("enrollLocal");
  button.disabled=true;
  try {
    const result=await api("/api/agents/enrollments",{method:"POST",body:"{}"});
    const command=`OMNIROUTE_CONTROL_PLANE_URL=${API} OMNIROUTE_AGENT_ENROLLMENT_CODE=${result.enrollmentCode} node provisioner/agent/runner.mjs`;
    $("agentEnrollment").classList.remove("hidden");
    $("agentEnrollment").innerHTML=`<strong>One-time code</strong><p><code>${escapeHtml(result.enrollmentCode)}</code></p><p>Expires: ${escapeHtml(new Date(result.expiresAt).toLocaleString())}</p><p>Run this on the target machine from the OmniRoute repository:</p><pre>${escapeHtml(command)}</pre><p>This release enrolls and monitors the device only. Remote deployment jobs remain disabled until the allow-listed local executor is completed.</p>`;
  } catch(error) {
    $("agentEnrollment").classList.remove("hidden");
    $("agentEnrollment").textContent=error.message;
  } finally { button.disabled=false; }
}
async function boot() {
  try {
    const result=await api("/api/me");
    showWorkspace(result.user);
    try { await api("/api/connections").then(async x=>{ for(const c of x.connections) await loadResources(c.provider); }); } catch(error) { status("deployStatus",error.message,"error"); }
  } catch { $("authState").textContent="Not connected"; }
}
$("login").addEventListener("click",()=>{window.location.href=API+"/auth/github";});
$("logout").addEventListener("click",async()=>{try{await api("/api/logout",{method:"POST",body:"{}"});}finally{window.location.reload();}});
$("connectRender").addEventListener("click",()=>connect("render"));
$("connectNeon").addEventListener("click",()=>connect("neon"));
$("connectSupabase").addEventListener("click",()=>connect("supabase"));
$("connectHostinger").addEventListener("click",()=>connect("hostinger"));
$("enrollLocal").addEventListener("click",enrollLocalAgent);
$("createNeon").addEventListener("change",event=>{$("newNeon").classList.toggle("hidden",!event.target.checked);$("existingNeon").classList.toggle("hidden",event.target.checked);});
$("makePlan").addEventListener("click",createPlan);
$("confirm").addEventListener("click",confirmPlan);
boot();
