'use strict';
/* The server renders every screen. This script routes (#/screen/id), swaps fragments in, draws the
   graph, and walks a settings change through preview and confirm. */
const $=id=>document.getElementById(id),enc=encodeURIComponent;
const RM=matchMedia('(prefers-reduced-motion: reduce)'),DARK=matchMedia('(prefers-color-scheme: dark)');

/* ---- the private address: #<key> is kept in this browser, then leaves the address bar ---- */
const KEYRE=/^[0-9a-f]{32}$/,KEYSLOT='memb-viewer-key',LAST='memb-viewer-route';
const NEEDKEY='This page needs its private address. Run memb web url and open that address once. This browser then remembers it.';
const store={get(k){try{return localStorage.getItem(k);}catch{return null;}},set(k,v){try{localStorage.setItem(k,v);}catch{}},drop(k){try{localStorage.removeItem(k);}catch{}}};
let KEY=(()=>{const f=location.hash.slice(1);if(KEYRE.test(f)){store.set(KEYSLOT,f);history.replaceState(null,'',location.pathname+(store.get(LAST)||'#/graph/memory'));return f;}const k=store.get(KEYSLOT);return k&&KEYRE.test(k)?k:'';})();
class Refused extends Error{}
async function call(path,method='GET'){
  const r=await fetch(path,{method,headers:KEY?{'X-Memb-Viewer':KEY}:{},cache:'no-store'});
  if(r.status===403){if(KEY){store.drop(KEYSLOT);KEY='';}throw new Refused(method==='POST'?'A change needs the private address. Run memb web url and open that address once.':NEEDKEY);}
  const html=(r.headers.get('content-type')||'').startsWith('text/html');
  const body=html?await r.text():await r.json().catch(()=>null);
  if(body&&body.error)throw new Error(body.error);
  if(!r.ok||body===null)throw new Error('memb answered '+r.status+'.');
  return body;
}
const qs=o=>{const s=new URLSearchParams(Object.entries(o).filter(([,v])=>v!==''&&v!=null)).toString();return s?'?'+s:'';};
const ui=(name,args={})=>call('/ui/'+name+qs(args));

/* ---- small helpers ---- */
function h(tag,attrs,...kids){const n=document.createElement(tag);for(const[k,v]of Object.entries(attrs||{})){if(v===false||v==null)continue;if(k==='onclick')n.addEventListener('click',v);else n.setAttribute(k,v===true?'':v);}n.append(...kids.filter(k=>k!=null&&k!==false).map(k=>k instanceof Node?k:String(k)));return n;}
function use(id,cls){const ns='http://www.w3.org/2000/svg',s=document.createElementNS(ns,'svg'),u=document.createElementNS(ns,'use');s.setAttribute('class',cls);s.setAttribute('aria-hidden','true');u.setAttribute('href','#i-'+id);s.append(u);return s;}
const berry=form=>{const s=use('berry','berry');s.dataset.form=form;return s;};
const DF={full:new Intl.DateTimeFormat(undefined,{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'}),day:new Intl.DateTimeFormat(undefined,{day:'numeric',month:'short'}),clock:new Intl.DateTimeFormat(undefined,{hour:'2-digit',minute:'2-digit'}),seconds:new Intl.DateTimeFormat(undefined,{hour:'2-digit',minute:'2-digit',second:'2-digit'})};
const ms=v=>/^\d+$/.test(v)?Number(v):Date.parse(v)||0;
function ago(t){const s=Math.max(0,(Date.now()-t)/1000);if(s<45)return 'just now';if(s<3600)return Math.round(s/60)+' min ago';if(s<86400)return Math.round(s/3600)+' h ago';if(s<1209600)return Math.round(s/86400)+' d ago';return DF.day.format(t);}
const when=(t,kind)=>!t?'unknown':kind==='ago'?ago(t):DF[kind||'full'].format(t);
const dur=v=>{const s=Math.round(v/1000);return s<60?s+' s':Math.floor(s/60)+' min '+(s%60)+' s';};
const OWN=['topic','fact','claim','lesson'];
function formVar(f){if(OWN.includes(f))return '--'+f;let x=0;for(const c of String(f))x=(x*31+c.charCodeAt(0))>>>0;return '--x'+x%4;}
const color=f=>getComputedStyle(document.documentElement).getPropertyValue(formVar(f)).trim();
/* what the server leaves to the browser: local times, durations and the colour of a form */
function dress(root){
  for(const e of root.querySelectorAll('[data-form]'))e.style.setProperty('--c','var('+formVar(e.dataset.form)+')');
  for(const e of root.querySelectorAll('time[data-ms],text[data-ms]')){const t=ms(e.dataset.ms);e.textContent=when(t,e.dataset.kind);if(e.tagName==='TIME'&&t)e.title=DF.full.format(t);}
  for(const e of root.querySelectorAll('option[data-ms]'))e.textContent+=when(ms(e.dataset.ms),'full');
  for(const e of root.querySelectorAll('[data-dur]'))e.textContent=dur(Number(e.dataset.dur));
  for(const e of root.querySelectorAll('[data-times]'))e.textContent=e.textContent.replace(/\d{4}-\d\d-\d\dT[\d:.]+Z/g,x=>when(Date.parse(x),'full'));
}
/* put a fragment in place; the same fragment again changes nothing, and open sections stay as they were */
const shown=new WeakMap();
/* a heading where the day changes, in the reader's own time zone */
function days(root){let last='';const today=DF.day.format(Date.now());for(const e of root.querySelectorAll('[data-day]')){const d=DF.day.format(ms(e.dataset.day));if(d!==last){last=d;e.before(h('li',{class:'day'},d===today?'Today':d));}}}
function put(box,html,fresh){
  if(shown.get(box)===html&&!fresh)return false;
  const open=new Map([...box.querySelectorAll('details[id]')].map(d=>[d.id,d.open])),top=box.scrollTop;
  box.innerHTML=html;shown.set(box,html);dress(box);days(box);
  if(!fresh){for(const[id,o]of open){const d=document.getElementById(id);if(d)d.open=o;}box.scrollTop=top;}else box.scrollTop=0;
  return true;
}
function fault(box,e){shown.delete(box);box.replaceChildren(h('div',{class:'fault',role:'alert'},h('b',{},e instanceof Refused?'Not connected':'This could not be read'),e instanceof TypeError?'memb does not answer. It may be restarting.':e.message));}

/* ---- tooltip ---- */
const tip=$('tip');let tipFor=null;
function showTip(x,y,title,sub){tip.replaceChildren(title,sub?h('small',{},sub):'');tip.classList.add('on');const r=tip.getBoundingClientRect();tip.style.transform='translate('+Math.max(8,Math.min(innerWidth-r.width-8,x+14))+'px,'+Math.max(8,Math.min(innerHeight-r.height-8,y+14))+'px)';}
function hideTip(){tip.classList.remove('on');tipFor=null;}
function tipOf(e,x,y){const d=e.dataset,t=d.subMs?when(ms(d.subMs),d.subKind||'full'):'';showTip(x,y,d.tip,[d.sub,t].filter(Boolean).join(' · '));}
document.addEventListener('pointermove',e=>{const t=e.target.closest?.('[data-tip]');if(t){tipFor=t;tipOf(t,e.clientX,e.clientY);}else if(tipFor)hideTip();});
document.addEventListener('focusin',e=>{const t=e.target.closest('[data-tip]');if(t&&t.matches(':focus-visible')){const r=t.getBoundingClientRect();tipFor=t;tipOf(t,r.left,r.bottom-6);}else if(tipFor)hideTip();});

/* ---- router ---- */
const HINT={
  scrolls:['scroll','Pick a session to read it','Each berry under a session is one chunk. A green ring is waiting, a half-coloured one is staged, a dark one is curated.'],
  curator:['curator','Pick a proposal or a run','A proposal shows what it would change and the words it came from. A run shows every step the curator took.'],
  history:['history','Pick a change to compare it','You see the memory before and after, and the command that goes back.'],
  forms:['form','Pick a form to see its fields','A form says what a memory of that kind holds and which edges it must have.']};
const TITLES={graph:'Graph',scrolls:'Scrolls',forms:'Forms',history:'History',pulse:'Pulse',curator:'Curator',activity:'Activity',checks:'Checks',health:'Health',settings:'Settings',logs:'Logs',search:'Search'};
let R={name:'graph',a:[],q:{}},turn=0,pocket='memory';
function parse(){
  const[path,query]=location.hash.replace(/^#\/?/,'').split('?');const a=path.split('/').filter(Boolean).map(decodeURIComponent);
  const name=TITLES[a[0]]?a.shift():'graph';return{name,a,q:Object.fromEntries(new URLSearchParams(query||''))};
}
function go(hash){if(location.hash===hash)route(true);else location.hash=hash;}
/* the list and the detail a route asks for */
function plan(r){
  const[x,y,z]=r.a;
  switch(r.name){
    case 'scrolls':return{list:['scrolls'],detail:x&&['reader',{session:x==='-'?'':x,chunk:y&&y!=='open'?y:'',offset:z||''}]};
    case 'curator':return{list:['curator',{status:r.q.status}],detail:x&&(x==='run'?['run',{id:y}]:['proposal',{id:y}])};
    case 'history':return{list:['history',{node:r.q.node}],detail:x&&['versions',{id:x,to:r.q.to||y,from:r.q.from,pocket:r.q.pocket}]};
    case 'forms':return{list:['forms'],detail:x&&['form',{form:x}]};
    case 'pulse':return{view:['pulse',{tz:-new Date().getTimezoneOffset()}]};
    case 'logs':return{view:['logs',{source:r.q.source,problems:r.q.problems,offset:r.q.offset}]};
    case 'checks':return{view:['checks',{since:r.q.since}]};
    default:return{view:[r.name]};
  }
}
function mark(){
  const d=$('detail').firstElementChild?.dataset||{};
  for(const row of $('list').querySelectorAll('.row')){const on=['session','proposal','run','rev','formRow'].some(k=>d[k]&&row.dataset[k]===d[k]);row.classList.toggle('here',on);const a=row.querySelector('.rowlink');if(on)a.setAttribute('aria-current','true');else a.removeAttribute('aria-current');}
}
/* quiet: a refresh of the screen that is already open */
async function route(quiet){
  const my=++turn,was=R;R=parse();const same=was.name===R.name&&!!shown.size;
  if(!quiet)store.set(LAST,location.hash);
  if(!quiet){card(null);G.hover=null;$('side').classList.remove('open');$('menu').setAttribute('aria-expanded','false');hideTip();}
  document.title=TITLES[R.name]+' · memberBerries';
  for(const a of document.querySelectorAll('[data-nav]'))a.dataset.nav===R.name?a.setAttribute('aria-current','page'):a.removeAttribute('aria-current');
  if(R.name==='graph'){$('view').hidden=$('split').hidden=true;$('graph').hidden=false;markPocket();return graphRoute(quiet);}
  markPocket();$('graph').hidden=true;
  if(R.name==='search'){$('split').hidden=true;$('view').hidden=false;return searchRoute(quiet,my);}
  const p=plan(R);
  if(p.view){
    $('split').hidden=true;$('view').hidden=false;
    if(quiet&&busy($('view')))return;
    try{const html=await ui(...p.view);if(my===turn)put($('view'),html,!quiet);}catch(e){if(my===turn&&(!quiet||!shown.has($('view'))))fault($('view'),e);throw e;}
    return;
  }
  const entering=$('split').hidden||was.name!==R.name;
  $('view').hidden=true;$('split').hidden=false;$('split').classList.toggle('reading',!!p.detail);
  if(entering&&!quiet){$('list').replaceChildren();shown.delete($('list'));}
  const list=busy($('list'))&&quiet?Promise.resolve():ui(...p.list).then(html=>{if(my===turn){put($('list'),html,entering&&!quiet);mark();}},e=>{if(my===turn&&!quiet)fault($('list'),e);throw e;});
  if(!p.detail){const[icon,t,s]=HINT[R.name];shown.delete($('detail'));$('detail').replaceChildren(h('div',{class:'hint'},use(icon,'icon'),h('b',{},t),h('p',{},s)));mark();return list;}
  const detail=quiet&&busy($('detail'))?Promise.resolve():ui(...p.detail).then(html=>{if(my!==turn)return;put($('detail'),html,!quiet);mark();if(!quiet&&!entering)$('detail').focus({preventScroll:true});},e=>{if(my===turn&&!quiet)fault($('detail'),e);throw e;});
  await Promise.all([list,detail]);
}
const busy=box=>!!box.querySelector('.offer')||(box.contains(document.activeElement)&&/INPUT|SELECT/.test(document.activeElement.tagName));

/* ---- search: what an agent would be given ---- */
/* "status=accepted, owner=Dewi": a comma starts a new property only when "name=" follows it. */
function readWhere(text){
  const parts=[];for(const seg of text.split(',')){if(!seg.trim())continue;if(parts.length&&!/^\s*[^=\s][^=]*=/.test(seg))parts[parts.length-1]+=','+seg;else parts.push(seg);}
  const o={};
  for(const part of parts){const i=part.indexOf('='),k=part.slice(0,Math.max(0,i)).trim(),raw=part.slice(i+1).trim();if(!k)throw new Error('Write properties as name=value, separated by commas.');
    if(Object.hasOwn(o,k))throw new Error('The properties name '+k+' twice.');
    o[k]=raw==='true'?true:raw==='false'?false:raw!==''&&String(Number(raw))===raw?Number(raw):raw;}
  return o;
}
async function searchRoute(quiet,my){
  const box=$('view'),{q='',form='',where=''}=R.q;if(quiet)return;
  const field=(name,label,value,max)=>h('input',{name,placeholder:label,'aria-label':label,value,maxlength:max,autocomplete:'off',spellcheck:'false'});
  const out=h('div',{'aria-live':'polite'},h('p',{class:'aside'},'Asking memb'));
  const f=h('form',{class:'askform',role:'search'},field('q','What to recall',q,512),field('form','Any form',form,64),field('where','name=value, ...',where,400),h('button',{class:'primary'},'Recall'));
  f.addEventListener('submit',e=>{e.preventDefault();go('#/search'+qs(Object.fromEntries(new FormData(f))));});
  shown.delete(box);box.replaceChildren(h('header',{},h('h1',{},'Search'),h('p',{},'The same answer an agent gets when it asks '+(pocket==='memory'?'the Memory Pocket':pocket))),f,out);
  if(!q){out.replaceChildren();f.q.focus();return;}
  try{
    const html=await ui('search',{query:q,form,where:where.trim()?JSON.stringify(readWhere(where)):'',pocket:pocket==='memory'?'':pocket});
    if(my!==turn)return;out.innerHTML=html;dress(out);
    G.match=new Set([...out.querySelectorAll('[data-hit]')].map(e=>e.dataset.hit));
  }catch(e){if(my===turn)fault(out,e);}
}

/* ======================================================
   THE BRAMBLE: one berry per memory, one drupelet per connection
   ====================================================== */
const cv=$('canvas'),cx=cv.getContext('2d');
const G={pocket:null,nodes:[],byId:new Map(),links:[],adj:new Map(),hidden:new Set(),sel:null,hover:null,match:null,retired:store.get('memb-viewer-retired')==='1',view:{x:0,y:0,k:1},goal:null,alpha:0,dirty:true,w:0,h:0,dpr:1,pal:{},touched:false};
const sprites=new Map();
function palette(){const s=getComputedStyle(document.documentElement),g=n=>s.getPropertyValue(n).trim();G.pal={ink:g('--ink'),ink2:g('--ink2'),ink3:g('--ink3'),bg:g('--bg'),stem:g('--stem'),leaf:g('--leaf'),accent:g('--accent')};sprites.clear();G.dirty=true;}
DARK.addEventListener('change',palette);
new ResizeObserver(()=>{const r=cv.getBoundingClientRect();if(!r.width)return;const first=!G.w;G.dpr=Math.min(2,devicePixelRatio||1);G.w=r.width;G.h=r.height;cv.width=Math.round(r.width*G.dpr);cv.height=Math.round(r.height*G.dpr);if(first||!G.touched)fitNow();G.dirty=true;}).observe(cv);

const drupelets=n=>Math.max(1,Math.min(24,n.deg));
const radius=n=>n.deg<=1?6:5+Math.sqrt(drupelets(n))*3.6;
/* a berry is drawn once per form and count, then stamped */
function sprite(form,count,retired){
  const key=form+count+retired;let s=sprites.get(key);if(s)return s;
  const R=64,pad=26,c=document.createElement('canvas');c.width=c.height=(R+pad)*2;const g=c.getContext('2d'),col=color(form);g.translate(R+pad,R+pad);
  if(form==='topic'&&!retired){g.fillStyle=G.pal.leaf;for(const a of[-.75,0,.75]){g.save();g.rotate(a);g.beginPath();g.moveTo(0,-R*.72);g.quadraticCurveTo(13,-R*1.08,0,-R*1.36);g.quadraticCurveTo(-13,-R*1.08,0,-R*.72);g.fill();g.restore();}}
  const r=count===1?R:R*Math.min(.56,1.18/Math.sqrt(count)),spread=R-r,dots=[];
  for(let i=0;i<count;i++){const d=count===1?0:spread*Math.sqrt((i+.5)/(count-.5)),a=i*2.39996+.6;dots.push([Math.cos(a)*d,Math.sin(a)*d]);}
  for(const[x,y]of dots.reverse()){
    g.beginPath();g.arc(x,y,r,0,6.2832);
    if(retired){g.strokeStyle=col;g.lineWidth=5;g.fillStyle=G.pal.bg;g.fill();g.stroke();continue;}
    g.fillStyle=col;g.fill();
    const l=g.createRadialGradient(x-r*.35,y-r*.4,r*.05,x,y,r);l.addColorStop(0,'rgba(255,255,255,.5)');l.addColorStop(.35,'rgba(255,255,255,.1)');l.addColorStop(.7,'rgba(0,0,0,0)');l.addColorStop(1,'rgba(0,0,0,.34)');g.fillStyle=l;g.fill();
  }
  s={c,unit:R};sprites.set(key,s);return s;
}
function merge(data){
  const old=G.byId,fresh=[];
  const list=data.nodes.map(raw=>{const id=String(raw.id),prev=old.get(id),n=prev||{id,x:0,y:0,vx:0,vy:0,fresh:true};
    Object.assign(n,{title:String(raw.title||'')||'Untitled node',desc:String(raw.desc||''),form:String(raw.form||'node'),status:raw.status,edges:raw.edges||[],props:raw.properties||{},created:raw.created_at_ms||0,updated:raw.updated_at_ms||0,deg:0});
    if(!prev)fresh.push(n);return n;});
  G.byId=new Map(list.map(n=>[n.id,n]));G.nodes=list;G.adj=new Map(list.map(n=>[n.id,[]]));G.links=[];const seen=new Set();
  for(const n of list)for(const e of n.edges){const a=e.dir==='in'?String(e.to):n.id,b=e.dir==='in'?n.id:String(e.to),k=a+'>'+b+'>'+e.label;
    if(!G.byId.has(a)||!G.byId.has(b)||seen.has(k))continue;seen.add(k);const label=String(e.label||'');
    G.links.push({a:G.byId.get(a),b:G.byId.get(b),label,bend:((Number(a)*7+Number(b)*13)%9-4)/34});G.byId.get(a).deg++;G.byId.get(b).deg++;G.adj.get(a).push({id:b,label,out:true});G.adj.get(b).push({id:a,label,out:false});}
  for(const n of list)n.r=radius(n);
  /* a new memory grows beside one it is tied to, so the picture does not jump; seeded, so it looks the same each time */
  const roots=fresh.filter(n=>n.form==='topic'&&n.deg).length||1;let t=0,loose=0;
  const rnd=id=>{const x=Math.sin(Number(id)*91.7)*43758.5;return x-Math.floor(x);};
  for(const n of [...fresh].sort((a,b)=>OWN.indexOf(a.form)-OWN.indexOf(b.form))){
    const nb=G.adj.get(n.id).map(x=>G.byId.get(x.id)).find(m=>!m.fresh),a=rnd(n.id)*6.283;
    if(nb){n.x=nb.x+Math.cos(a)*60;n.y=nb.y+Math.sin(a)*60;}
    /* tied to nothing: laid out like seeds on a sunflower */
    else if(!n.deg){const i=loose++,d=34*Math.sqrt(i+.5);n.x=Math.cos(i*2.39996)*d;n.y=Math.sin(i*2.39996)*d;}
    else{const q=t++/roots*6.283,d=old.size?60:70+roots*26;n.x=Math.cos(q)*d*1.35;n.y=Math.sin(q)*d;}
    n.fresh=false;}
  if(fresh.length){G.alpha=old.size?.5:1;if(!old.size){for(let i=Math.max(80,Math.min(320,9e4/list.length));i>0;i--)tick();G.alpha=0;fitNow();}}
  G.dirty=true;
}
const visible=n=>!G.hidden.has(n.form);
function tick(){
  const a=G.alpha,R=240,wide=Math.sqrt(Math.max(.6,Math.min(2,(G.w||4)/(G.h||3)))),cells=new Map();
  for(const n of G.nodes){if(!visible(n))continue;const k=Math.floor(n.x/R)+','+Math.floor(n.y/R);(cells.get(k)||cells.set(k,[]).get(k)).push(n);}
  for(const n of G.nodes){if(!visible(n))continue;const gx=Math.floor(n.x/R),gy=Math.floor(n.y/R);
    for(let i=-1;i<=1;i++)for(let j=-1;j<=1;j++)for(const m of cells.get((gx+i)+','+(gy+j))||[]){if(m===n)continue;let dx=n.x-m.x,dy=n.y-m.y,d2=dx*dx+dy*dy;if(d2>R*R)continue;if(d2<1){dx=.5;dy=n.id>m.id?.5:-.5;d2=1;}
      const d=Math.sqrt(d2),f=(n.r+m.r+24)**2*(n.form==='topic'&&m.form==='topic'?9:.75)/d2*a;n.vx+=dx/d*f;n.vy+=dy/d*f;}}
  for(const l of G.links){if(!visible(l.a)||!visible(l.b))continue;const dx=l.b.x-l.a.x,dy=l.b.y-l.a.y,d=Math.hypot(dx,dy)||1,f=(d-(l.a.r+l.b.r+34))*.1*a;l.a.vx+=dx/d*f;l.a.vy+=dy/d*f;l.b.vx-=dx/d*f;l.b.vy-=dy/d*f;}
  for(const n of G.nodes){if(n.held){n.vx=n.vy=0;continue;}n.vx-=n.x*.011/wide*a;n.vy-=n.y*.011*wide*a;n.vx*=.78;n.vy*=.78;n.x+=n.vx;n.y+=n.vy;}
  G.alpha=Math.max(0,a-.006);
}
const sx=x=>x*G.view.k+G.view.x,sy=y=>y*G.view.k+G.view.y,size=n=>n.r*Math.max(.5,G.view.k);
function fitView(ids){let a=1e9,b=1e9,c=-1e9,d=-1e9;for(const n of G.nodes){if(!visible(n)||ids&&!ids.has(n.id))continue;a=Math.min(a,n.x-n.r);b=Math.min(b,n.y-n.r);c=Math.max(c,n.x+n.r);d=Math.max(d,n.y+n.r);}
  if(c<a||!G.w)return{x:G.w/2,y:G.h/2,k:1};const px=Math.min(72,G.w*.08),py=56,k=Math.max(.05,Math.min(ids?2.4:1.9,(G.w-px*2)/(c-a||1),(G.h-py*2)/(d-b||1)));return{k,x:G.w/2-(a+c)/2*k,y:G.h/2-(b+d)/2*k};}
function fitNow(){G.view=fitView();G.goal=null;G.touched=false;G.dirty=true;}
function glide(v){if(RM.matches||document.hidden){G.view=v;G.goal=null;}else G.goal=v;G.dirty=true;}
function zoomAt(f,px=G.w/2,py=G.h/2){const k=Math.max(.05,Math.min(5,G.view.k*f));G.view={x:px-(px-G.view.x)*k/G.view.k,y:py-(py-G.view.y)*k/G.view.k,k};G.goal=null;G.touched=true;G.dirty=true;}
function lines(text,max){const out=[''];for(const w of text.split(/\s+/)){const t=out[out.length-1];if(!t)out[out.length-1]=w;else if(t.length+w.length<max)out[out.length-1]+=' '+w;else if(out.length<2)out.push(w);else{out[1]+='…';break;}}return out;}
function draw(){
  const k=G.view.k,f=G.hover||G.sel,near=f?new Set([f,...(G.adj.get(f)||[]).map(x=>x.id)]):null,hit=G.match;
  cx.setTransform(G.dpr,0,0,G.dpr,0,0);cx.clearRect(0,0,G.w,G.h);
  const faint=n=>near?!near.has(n.id):hit?!hit.has(n.id):false;
  const tags=[];
  for(const l of G.links){if(!visible(l.a)||!visible(l.b))continue;const on=f&&(l.a.id===f||l.b.id===f);
    const x1=sx(l.a.x),y1=sy(l.a.y),x2=sx(l.b.x),y2=sy(l.b.y),mx=(x1+x2)/2+(y2-y1)*l.bend,my=(y1+y2)/2-(x2-x1)*l.bend;
    cx.globalAlpha=on?1:near||hit?.14:.55;cx.strokeStyle=on?G.pal.ink2:G.pal.stem;cx.lineWidth=on?1.75:Math.max(.6,Math.min(1.5,1.1*k));cx.beginPath();cx.moveTo(x1,y1);cx.quadraticCurveTo(mx,my,x2,y2);cx.stroke();
    if(on&&k>.7)tags.push([l.label,(x1+x2)/4+mx/2,(y1+y2)/4+my/2]);}
  for(const n of G.nodes){if(!visible(n))continue;const x=sx(n.x),y=sy(n.y),r=size(n);if(x<-60||y<-60||x>G.w+60||y>G.h+60)continue;
    const s=sprite(n.form,drupelets(n),n.status!=='active'),q=r/s.unit*s.c.width;cx.globalAlpha=faint(n)?.16:1;cx.drawImage(s.c,x-q/2,y-q/2,q,q);
    if(n.id===f){cx.strokeStyle=G.pal.ink;cx.lineWidth=1.5;cx.beginPath();cx.arc(x,y,r+5,0,6.2832);cx.stroke();}}
  /* names: subjects first, then whatever still fits without touching another name */
  const berries=G.nodes.filter(n=>visible(n)&&!faint(n)).map(n=>{const x=sx(n.x),y=sy(n.y),r=size(n)-2;return[x-r,y-r,x+r,y+r,n.id];});
  const taken=[],clash=(b,id)=>taken.some(t=>t[0]<b[2]&&t[2]>b[0]&&t[1]<b[3]&&t[3]>b[1])||berries.some(t=>t[4]!==id&&t[0]<b[2]&&t[2]>b[0]&&t[1]<b[3]&&t[3]>b[1]);
  const order=G.nodes.filter(visible).sort((a,b)=>(b.id===f)-(a.id===f)||(b.form==='topic')-(a.form==='topic')||b.deg-a.deg);
  cx.textAlign='center';cx.lineJoin='round';
  for(const n of order){const key=near?.has(n.id)||hit?.has(n.id);if(faint(n)||!(n.form==='topic'?k>.3:key||k>.85))continue;
    const x=sx(n.x);let y=sy(n.y)+size(n)+(n.form==='topic'?17:15);if(x<-60||y<0||x>G.w+60||y>G.h+20)continue;
    cx.font=n.form==='topic'?'600 13px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif':'400 12px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif';
    const ls=lines(n.title,24),w=Math.max(...ls.map(t=>cx.measureText(t).width))/2+3,boxAt=v=>[x-w,v-12,x+w,v+ls.length*15-9];
    if(clash(boxAt(y),n.id)){const up=sy(n.y)-size(n)*(n.form==='topic'?1.4:1)-ls.length*15+8;if(!clash(boxAt(up),n.id))y=up;else if(n.form!=='topic'&&n.id!==f)continue;}taken.push(boxAt(y));
    cx.globalAlpha=1;cx.lineWidth=4;cx.strokeStyle=G.pal.bg;cx.fillStyle=n.form==='topic'||key?G.pal.ink:G.pal.ink2;ls.forEach((t,i)=>{cx.strokeText(t,x,y+i*15);cx.fillText(t,x,y+i*15);});}
  cx.font='400 11px "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif';cx.lineWidth=4;cx.strokeStyle=G.pal.bg;cx.fillStyle=G.pal.ink3;
  if(tags.length<4||new Set(tags.map(t=>t[0])).size>1)for(const[t,x,y]of tags){const w=cx.measureText(t).width/2+2,b=[x-w,y-8,x+w,y+6];if(clash(b,null))continue;taken.push(b);cx.strokeText(t,x,y+3);cx.fillText(t,x,y+3);}
  cx.globalAlpha=1;
}
function frame(){
  if(!$('graph').hidden){
    if(G.alpha>.004){tick();G.dirty=true;}
    if(G.goal){const v=G.view,g=G.goal;v.x+=(g.x-v.x)*.16;v.y+=(g.y-v.y)*.16;v.k+=(g.k-v.k)*.16;if(Math.abs(g.x-v.x)+Math.abs(g.y-v.y)+Math.abs(g.k-v.k)*100<.4){G.view={...g};G.goal=null;}G.dirty=true;}
    if(G.dirty&&G.w){G.dirty=false;draw();}
  }
  requestAnimationFrame(frame);
}
/* the card for the berry under the pointer; it moves down when that berry is in its corner */
function card(n){
  const c=$('card');c.hidden=!n;if(!n)return;
  c.replaceChildren(h('div',{class:'kind'},berry(n.form),n.form+', '+n.deg+(n.deg===1?' connection':' connections')+(n.status==='active'?'':', '+n.status)),h('b',{},n.title),n.desc?h('p',{},n.desc):'');
  dress(c);c.classList.remove('low');const r=size(n)+16;
  c.classList.toggle('low',sx(n.x)+r>c.offsetLeft&&sy(n.y)-r<c.offsetTop+c.offsetHeight);
}
/* pointer and keys */
function hitAt(px,py){let best=null,bd=1e9;for(const n of G.nodes){if(!visible(n))continue;const d=Math.hypot(sx(n.x)-px,sy(n.y)-py);if(d<Math.max(10,size(n)+4)&&d<bd){best=n;bd=d;}}return best;}
const at=e=>{const r=cv.getBoundingClientRect();return[e.clientX-r.left,e.clientY-r.top];};
const touches=new Map();let ptr=null,pinch=0;
cv.addEventListener('pointerdown',e=>{if(e.button)return;const[x,y]=at(e);touches.set(e.pointerId,[x,y]);cv.setPointerCapture(e.pointerId);card(null);
  if(touches.size===2){if(ptr?.n)ptr.n.held=false;ptr=null;pinch=0;return;}
  const n=hitAt(x,y);ptr={x,y,n,moved:0,vx:G.view.x,vy:G.view.y};G.goal=null;if(n)n.held=true;else cv.classList.add('drag');});
cv.addEventListener('pointermove',e=>{const[x,y]=at(e);
  if(touches.has(e.pointerId))touches.set(e.pointerId,[x,y]);
  if(touches.size===2){const[a,b]=[...touches.values()],d=Math.hypot(a[0]-b[0],a[1]-b[1]);if(pinch)zoomAt(d/pinch,(a[0]+b[0])/2,(a[1]+b[1])/2);pinch=d;return;}
  if(ptr){ptr.moved=Math.max(ptr.moved,Math.hypot(x-ptr.x,y-ptr.y));if(ptr.moved<4)return;G.touched=true;
    if(ptr.n){ptr.n.x=(x-G.view.x)/G.view.k;ptr.n.y=(y-G.view.y)/G.view.k;if(!RM.matches)G.alpha=Math.max(G.alpha,.2);}else{G.view.x=ptr.vx+x-ptr.x;G.view.y=ptr.vy+y-ptr.y;}G.dirty=true;return;}
  const n=hitAt(x,y),id=n?n.id:null;if(id!==G.hover){G.hover=id;G.dirty=true;cv.classList.toggle('over',!!n);card(e.pointerType==='touch'?null:n);}});
function release(e){touches.delete(e.pointerId);pinch=0;if(!ptr)return;const p=ptr;ptr=null;cv.classList.remove('drag');if(p.n)p.n.held=false;if(p.moved<4&&e.type==='pointerup')go('#/graph/'+G.pocket+(p.n?'/'+p.n.id:''));G.dirty=true;}
cv.addEventListener('pointerup',release);cv.addEventListener('pointercancel',release);
cv.addEventListener('pointerleave',()=>{if(!ptr){G.hover=null;card(null);G.dirty=true;}});
cv.addEventListener('wheel',e=>{e.preventDefault();const[x,y]=at(e);zoomAt(Math.exp(-e.deltaY*(e.ctrlKey?.01:.0014)),x,y);},{passive:false});
cv.addEventListener('dblclick',()=>glide(fitView()));
cv.addEventListener('keydown',e=>{const p={ArrowLeft:[50,0],ArrowRight:[-50,0],ArrowUp:[0,50],ArrowDown:[0,-50]}[e.key];if(p){G.view.x+=p[0];G.view.y+=p[1];G.touched=true;}else if(e.key==='+'||e.key==='=')zoomAt(1.25);else if(e.key==='-')zoomAt(.8);else if(e.key==='Escape')go('#/graph/'+G.pocket);else return;e.preventDefault();G.goal=null;G.dirty=true;});
$('zin').onclick=()=>zoomAt(1.3);$('zout').onclick=()=>zoomAt(1/1.3);$('fit').onclick=()=>{G.touched=false;glide(fitView());};
$('shake').onclick=()=>{for(const n of G.nodes){n.vx+=(Math.random()-.5)*14;n.vy+=(Math.random()-.5)*14;}G.alpha=.9;if(RM.matches){while(G.alpha>.004)tick();}G.dirty=true;};
$('retired').checked=G.retired;
$('retired').onchange=e=>{G.retired=e.target.checked;store.set('memb-viewer-retired',G.retired?'1':'0');G.touched=false;route(true).then(()=>glide(fitView()),()=>{});};

function legend(){
  const c={};for(const n of G.nodes)c[n.form]=(c[n.form]||0)+1;
  const order=[...OWN,...Object.keys(c).filter(f=>!OWN.includes(f)).sort()].filter(f=>c[f]);
  $('legend').replaceChildren(...order.map(f=>h('button',{type:'button','aria-pressed':String(!G.hidden.has(f)),'data-f':f,onclick(){G.hidden.has(f)?G.hidden.delete(f):G.hidden.add(f);this.setAttribute('aria-pressed',String(!G.hidden.has(f)));glide(fitView());}},berry(f),f,h('small',{},c[f]))));
  dress($('legend'));
  const day=G.nodes.filter(n=>n.updated>Date.now()-864e5).length;
  const gone=G.nodes.filter(n=>n.status!=='active').length;
  $('counts').textContent=G.links.length+' edges, '+day+' changed in the last 24 h'+(G.retired?', '+(gone||'none')+' retired':'');
}
function nodePanel(n){
  const list=(t,out)=>{const l=G.adj.get(n.id).filter(x=>x.out===out);return l.length?[h('h2',{},t),h('ul',{class:'links'},...l.map(x=>{const m=G.byId.get(x.id);return h('li',{},h('a',{href:'#/graph/'+G.pocket+'/'+m.id},berry(m.form),h('span',{},m.title),h('small',{},x.label)));}))]:[];};
  const{source_chunks:src,...props}=n.props,rows=Object.entries(props);
  const chunks=Array.isArray(src)?src.filter(c=>c&&c.chunk_id):[];
  const mem=G.pocket==='memory';
  $('panel').replaceChildren(h('div',{class:'kind'},berry(n.form),n.form,h('small',{},'#'+n.id+(n.status==='active'?'':', '+n.status)),h('button',{type:'button',class:'quiet','aria-label':'Close details',onclick:()=>go('#/graph/'+G.pocket)},'Close')),
    h('h1',{},n.title),n.desc?h('p',{class:'desc'},n.desc):'',
    h('p',{class:'meta'},h('span',{},'written '+when(n.created,'full')),n.updated>n.created+1000?h('span',{},'changed '+ago(n.updated)):''),
    ...list('Points to',true),...list('Pointed at by',false),
    ...(rows.length?[h('h2',{},'Properties'),h('dl',{class:'facts'},...rows.map(([k,v])=>h('div',{},h('dt',{},k.replaceAll('_',' ')),h('dd',{},typeof v==='string'?v:JSON.stringify(v)))))]:[]),
    ...(chunks.length?[h('h2',{},'Where it came from'),h('ul',{class:'plain'},...chunks.map(c=>h('li',{},h('a',{href:'#/scrolls/'+enc(c.session_id||'-')+'/'+enc(c.chunk_id)},'Read chunk '+Number(String(c.chunk_id).slice(-4)||0)))))]:[]),
    h('div',{class:'acts'},h('a',{class:'button',href:'#/history/'+n.id+(mem?'':'?pocket='+enc(G.pocket))},'Compare versions')));
  shown.delete($('panel'));dress($('panel'));
}
function markPocket(){for(const a of document.querySelectorAll('[data-pocket]'))R.name==='graph'&&a.dataset.pocket===pocket?a.setAttribute('aria-current','page'):a.removeAttribute('aria-current');}
function blank(title,text){const b=$('blank');b.hidden=!title;if(title)b.replaceChildren(h('b',{},title),text);}
async function graphRoute(quiet){
  const my=turn,id=R.a[0]||pocket,node=R.a[1]||null;pocket=id;markPocket();
  const other=G.pocket!==id;
  if(other){Object.assign(G,{pocket:id,nodes:[],byId:new Map(),links:[],adj:new Map(),hidden:new Set(),sel:null,hover:null,match:null});legend();blank('','');}
  const off=document.querySelector('[data-pocket="'+CSS.escape(id)+'"]:not([data-state=on])');
  const pick=()=>{
    const n=node&&G.byId.get(node),moved=G.sel!==(n?n.id:null);G.sel=n?n.id:null;G.dirty=true;
    if(n){nodePanel(n);if(moved||!quiet){if(moved)$('panel').scrollTop=0;G.touched=true;glide(fitView(new Set([n.id,...G.adj.get(n.id).map(x=>x.id)])));}return true;}
    if(moved){G.touched=false;glide(fitView());}return false;};
  if(!other&&G.nodes.length&&!quiet&&node&&pick())return;
  const info=ui('pocket',{id});info.catch(()=>{});
  if(!off){
    try{const d=await call('/api/graph'+qs({pocket:id,retired:G.retired?1:''}));if(my!==turn)return;merge(d);legend();blank(G.nodes.length?'':'No memories yet','The first remember writes one here.');}
    catch(e){if(my===turn&&!G.nodes.length)blank(e instanceof Refused?'Not connected':'The graph could not be read',e instanceof TypeError?'memb does not answer. It may be restarting.':e.message);if(my===turn&&!G.nodes.length)$('panel').replaceChildren();throw e;}
  }else blank('This pocket is '+off.dataset.state,off.dataset.why||'Its memories are not read.');
  if(my!==turn||pick())return;
  const html=await info;if(my!==turn)return;
  put($('panel'),(node?'<p class="aside">Node '+Number(node)+' is not in this picture. It may be retired.</p>':'')+html,!quiet);
}

/* ---- find ---- */
const q=$('q'),hits=$('hits');let pickAt=0,options=[];
const closeHits=()=>{hits.hidden=true;q.setAttribute('aria-expanded','false');q.removeAttribute('aria-activedescendant');};
function choose(i){pickAt=(i+options.length)%options.length;options.forEach((o,j)=>o.setAttribute('aria-selected',String(j===pickAt)));q.setAttribute('aria-activedescendant',options[pickAt].id);}
function find(){
  const t=q.value.trim().toLowerCase();if(!t){G.match=null;G.dirty=true;closeHits();return;}
  const rank=n=>n.title.toLowerCase().startsWith(t)?0:n.title.toLowerCase().includes(t)?1:2;
  const all=G.nodes.filter(n=>visible(n)&&(n.title+' '+n.desc).toLowerCase().includes(t)).sort((a,b)=>rank(a)-rank(b)||b.deg-a.deg);
  G.match=new Set(all.map(n=>n.id));G.dirty=true;
  const opt=(i,fn,...kids)=>h('div',{role:'option',id:'hit-'+i,'aria-selected':'false',onclick:()=>{closeHits();fn();}},...kids);
  options=all.slice(0,7).map((n,i)=>opt(i,()=>{q.value='';G.match=null;go('#/graph/'+G.pocket+'/'+n.id);$('panel').focus({preventScroll:true});},berry(n.form),h('span',{},n.title),h('small',{},n.form+(n.status==='active'?'':', '+n.status))));
  const ask=opt('ask',()=>go('#/search'+qs({q:q.value.trim()})),use('search','icon'),h('span',{},'Recall by meaning'),h('small',{},'Shift Enter'));ask.classList.add('ask');options.push(ask);
  hits.replaceChildren(...(all.length?[]:[h('p',{},'No title or text matches in this pocket')]),...options);dress(hits);hits.hidden=false;q.setAttribute('aria-expanded','true');choose(0);
}
q.addEventListener('input',find);q.addEventListener('focus',()=>{if(q.value.trim())find();});
q.addEventListener('keydown',e=>{if(e.key==='ArrowDown'||e.key==='ArrowUp'){if(hits.hidden)return;e.preventDefault();choose(pickAt+(e.key==='ArrowDown'?1:-1));}else if(e.key==='Escape'){q.value='';find();q.blur();}
  else if(e.key==='Enter'){e.preventDefault();if(!q.value.trim())return;if(e.shiftKey)options.at(-1).click();else options[pickAt]?.click();}});
$('find').addEventListener('submit',e=>e.preventDefault());
document.addEventListener('pointerdown',e=>{if(!e.target.closest('.find'))closeHits();if(!e.target.closest('.side,#menu'))menu(false);});
document.addEventListener('keydown',e=>{const typing=/INPUT|SELECT|TEXTAREA/.test(document.activeElement?.tagName);if(e.key==='/'&&!typing){e.preventDefault();q.focus();}
  if(e.key==='Escape'){hideTip();if($('side').classList.contains('open')){menu(false);$('menu').focus();}}});
function menu(open){$('side').classList.toggle('open',open);$('menu').setAttribute('aria-expanded',String(open));if(open)$('side').querySelector('a').focus();}
$('menu').onclick=()=>menu(!$('side').classList.contains('open'));

/* ---- forms, copies and changes inside the fragments ---- */
document.addEventListener('submit',e=>{const f=e.target;
  if(f.dataset.go){e.preventDefault();go('#/'+f.dataset.go+qs(Object.fromEntries(new FormData(f))));}
  else if(f.dataset.title){e.preventDefault();rename(f,e.submitter?.name==='clear'?'':f.elements.title.value);}
  else if(f.dataset.set){e.preventDefault();change(f.parentElement.querySelector('.change'),'config/set',{key:f.dataset.set,value:f.elements.value.value});}});
document.addEventListener('change',e=>{const f=e.target.closest('[data-versions]');if(f){document.activeElement.blur();go('#/history/'+f.dataset.versions+qs({...Object.fromEntries(new FormData(f)),pocket:f.dataset.pocket==='memory'?'':f.dataset.pocket,node:R.q.node}));}});
document.addEventListener('input',e=>{const t=e.target;
  if(t.matches('[data-filter]')){const v=t.value.trim().toLowerCase();for(const g of document.querySelectorAll('[data-group]')){let any=false;for(const li of g.querySelectorAll('[data-name]')){li.hidden=!!v&&!li.dataset.name.replaceAll('_',' ').includes(v.replaceAll('_',' '));any||=!li.hidden;}g.hidden=!any;}}
  const f=t.closest('[data-set]');if(f)f.querySelector('[type=submit]').disabled=t.value===t.defaultValue;});
document.addEventListener('click',async e=>{
  const c=e.target.closest('[data-copy]');if(c){const s=c.querySelector('span');try{await navigator.clipboard.writeText(c.dataset.copy);s.textContent='Copied';}catch{s.textContent='Select and copy';getSelection().selectAllChildren(c.querySelector('code'));}setTimeout(()=>{s.textContent='Copy';},1600);return;}
  if(e.target.closest('[data-reload]'))return refresh();
  const b=e.target.closest('[data-change]');if(b)change(b.closest('li').querySelector('.change'),b.dataset.change,b.dataset.key?{key:b.dataset.key,...(b.dataset.value?{value:b.dataset.value}:{})}:{});
});
/* every change: memb says what would change, the owner confirms, memb does it */
async function change(out,path,args){
  const say=(text,bad,...acts)=>out.replaceChildren(h('div',{class:'offer'+(bad?' bad':'')},h('p',{},text),...acts));
  const full=o=>{const s=new URLSearchParams(o).toString();return call('/api/'+path+(s?'?'+s:''),'POST');};
  const close=h('button',{type:'button',onclick:()=>out.replaceChildren()},'Close');
  say('Asking memb what would change');
  try{
    const p=await full(args),v=p.preview;
    const text=v.action==='set'?v.key+' goes from '+v.from+' to '+v.to:v.action==='unset'?v.key+' goes from '+v.from+' back to its default':v.detail;
    const yes=h('button',{type:'button',class:'primary',async onclick(){say('Working');
      try{const d=await full({...args,confirm:p.confirm});say(d.done.message||d.done.key+' is now '+d.done.value,false);setTimeout(()=>{out.replaceChildren();refresh();},path==='daemon/restart'?3000:1400);}catch(e){say(e.message,true,close);}}},'Confirm');
    say(text+(v.older_memb_refuses?'. A memb older than 0.21.0 would then refuse config.toml.':''),false,yes,h('button',{type:'button',onclick:()=>out.replaceChildren()},'Cancel'));yes.focus();
  }catch(e){say(e.message,true,close);}
}

/* a title is shown here only and can be changed back, so Save is the confirmation */
async function rename(f,title){
  const out=f.parentElement.querySelector('.change'),post=o=>call('/api/scroll/title'+'?'+new URLSearchParams({session:f.dataset.title,title,...o}),'POST');
  try{const p=await post({});await post({confirm:p.confirm});document.activeElement.blur();f.closest('details').open=false;out.replaceChildren();await refresh();}
  catch(e){out.replaceChildren(h('div',{class:'offer bad'},h('p',{},e.message),h('button',{type:'button',onclick:()=>out.replaceChildren()},'Close')));}
}

/* ---- keep it current ---- */
let timer=0;
async function sides(){
  const[p,s]=await Promise.allSettled([ui('pockets'),ui('status')]);
  if(p.status==='fulfilled'&&put($('pockets'),p.value))markPocket();
  if(s.status==='fulfilled')put($('status'),s.value);
  if(p.status==='rejected')throw p.reason;
}
async function refresh(quiet=true){
  clearTimeout(timer);const u=$('updated');let wait=30000;
  try{await sides();
    /* a refusal about one screen is shown on that screen; only a lost or locked server concerns the page */
    await route(quiet).catch(e=>{if(e instanceof TypeError||e instanceof Refused)throw e;});u.textContent='Updated '+DF.clock.format(Date.now());u.classList.remove('bad');for(const t of document.querySelectorAll('time[data-kind=ago]'))t.textContent=ago(ms(t.dataset.ms));}
  catch(e){wait=e instanceof TypeError?5000:30000;u.classList.add('bad');u.textContent=e instanceof TypeError?'Reconnecting':e instanceof Refused?'Not connected':'Not up to date';}
  timer=setTimeout(()=>{if(!document.hidden)refresh();},wait);
}
$('refresh').onclick=()=>refresh();
document.addEventListener('visibilitychange',()=>{if(!document.hidden)refresh();});
addEventListener('hashchange',()=>route(false).catch(()=>{}));
if(!location.hash||location.hash==='#')history.replaceState(null,'',store.get(LAST)||'#/graph/memory');
palette();requestAnimationFrame(frame);refresh(false);
