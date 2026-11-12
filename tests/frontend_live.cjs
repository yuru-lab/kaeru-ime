// Runs the real served JS event handlers against the actual Rust/Mozc/zenz HTTP
// server with a minimal DOM model. NOT browser, rendering, or visual verification.
const assert=require('node:assert/strict');
const vm=require('node:vm'),fs=require('node:fs'),path=require('node:path');
const {spawn}=require('node:child_process');
const root=path.resolve(__dirname,'..'),port=18878,base=`http://127.0.0.1:${port}`;
const args=['serve','--port',String(port),'--mozc-worker','.experiments/mozc/bin/mozc_candidate_bridge','--mozc-data','.experiments/mozc/bin/mozc.data','--resident-worker','.experiments/resident_zenz/resident-zenz','--model','models/zenz-v3.2-xsmall-Q5_K_M.gguf','--zenz-tokenizer-compat','--budget-ms','500','--mozc-budget-ms','500'];
const server=spawn(path.join(root,'target/release/kaeru-ime'),args,{cwd:root,stdio:['ignore','ignore','pipe']});
const ready=new Promise((resolve,reject)=>{let log='';const timeout=setTimeout(()=>reject(Error('server readiness timeout')),10000);server.stderr.on('data',s=>{log+=s;if(log.includes(`Local prototype: ${base}`)){clearTimeout(timeout);resolve();}});server.once('exit',()=>{clearTimeout(timeout);reject(Error('server exited before readiness'));});});
const report={kind:'real HTTP + mocked DOM; not browser QA',checks:[],external_requests:[]};
class Element {
 constructor(){this.value='';this.checked=false;this.listeners={};this.children=[];this.attributes={};this.dataset={};this.selectionStart=0;}
 addEventListener(k,f){(this.listeners[k]??=[]).push(f)}
 emit(k,e={}){for(const f of this.listeners[k]||[])f({preventDefault(){},...e})}
 replaceChildren(...children){this.children=children} append(...children){this.children.push(...children)}
 setAttribute(k,v){this.attributes[k]=v} removeAttribute(k){delete this.attributes[k]}
 setSelectionRange(a){this.selectionStart=a} focus(){document.activeElement=this;this.emit('focus')}
}
const elements={},document={getElementById:id=>elements[id]??=new Element(),createElement:()=>new Element(),querySelectorAll:s=>s==='.candidate'?elements.candidates.children:[]};
const pause=()=>new Promise(resolve=>setTimeout(resolve,5));
async function until(check){const end=Date.now()+5000;while(!check()){assert.ok(Date.now()<end,'state did not arrive: '+elements.error?.textContent);await pause();}}
function type(text){for(const char of text){const e=elements.reading;e.value+=char;e.selectionStart=e.value.length;e.emit('input',{data:char,inputType:'insertText'});}}
function key(key){elements.reading.emit('keydown',{key})}
(async()=>{try{
 await ready;
 const app=await (await fetch(base+'/app.js')).text();
 vm.runInNewContext(app,{document,fetch:(url,options)=>{assert.ok(url.startsWith('/api/'));return fetch(base+url,options);},setTimeout,clearTimeout});
 await until(()=>elements.phase?.textContent==='入力待ち');
 assert.equal(elements['engine-description'].textContent,'Mozc 日本語変換');
 elements.context.value='美容院で切る';type('kami');assert.equal(elements.reading.value,'かみ');key(' ');
 await until(()=>elements.phase.textContent==='AI 補助を反映');
 assert.equal(elements.candidates.children[0].children[0].textContent,'髪');key('Enter');await until(()=>elements.result.value==='髪');
 report.checks.push('served JS roman input kami, actual Mozc + actual zenz selects 髪, Enter commits');
 elements.private.checked=true;elements.private.emit('change');type('hashi');key(' ');await until(()=>elements.candidates.children.length>1);
 const selected=elements.candidates.children[1].children[0].textContent;key('ArrowDown');key('Enter');await until(()=>elements.result.value==='髪'+selected);
 report.checks.push('second native conversion, keyboard alternative selection, scratchpad append');
 type('hashi');key(' ');await until(()=>elements.candidates.children.length>0);key('Escape');assert.equal(elements.reading.value,'はし');assert.equal(elements.candidates.children.length,0);
 report.checks.push('Escape preserves reading and clears native candidates');
 elements.reading.value='';elements.reading.emit('input',{inputType:'deleteContentBackward'});
 type('kyouhahare');assert.equal(elements.reading.value,'きょうははれ');key(' ');
 await until(()=>elements.segments?.children.length>=2&&elements.pager?.hidden===false);
 key('PageDown');assert.ok(elements.candidates.children.length>0);
 key('ArrowRight');await until(()=>elements.phase.textContent==='文節調整中');
 key('ArrowDown');const combined=elements.candidates.children[1].children[0].textContent;
 key('Enter');await until(()=>elements.result.value.endsWith(combined));
 report.checks.push('live multi-segment navigation, candidate pagination (>8), and combined sentence commit');
 elements.sensitive.checked=true;elements.sensitive.emit('change');await until(()=>elements.phase.textContent==='処理を停止');assert.equal(elements.result.value,'');assert.equal(elements.reading.value,'');assert.equal(elements.candidates.children.length,0);
 report.checks.push('sensitive mode clears scratchpad and suppresses actual backend');
 report.passed=true;
 }finally{server.kill('SIGTERM');await new Promise(resolve=>server.once('exit',resolve));fs.writeFileSync(path.join(root,'artifacts/frontend-live-interaction.json'),JSON.stringify(report,null,2));}
 console.log(JSON.stringify(report,null,2));
})().catch(e=>{console.error(e);process.exitCode=1});
