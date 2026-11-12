const assert=require('node:assert/strict'),vm=require('node:vm'),fs=require('node:fs');
class Element {
 constructor(){this.value='';this.checked=false;this.listeners={};this.children=[];this.attributes={};this.dataset={};this.selectionStart=0;}
 addEventListener(k,f){(this.listeners[k]??=[]).push(f)}
 emit(k,e={}){for(const f of this.listeners[k]||[])f({preventDefault(){},...e})}
 replaceChildren(...children){this.children=children} append(...children){this.children.push(...children)}
 setAttribute(k,v){this.attributes[k]=v} removeAttribute(k){delete this.attributes[k]}
 setSelectionRange(a){this.selectionStart=a} focus(){document.activeElement=this;this.emit('focus')}
}
const elements={},requests=[],deferred=[];let revision=0,delayConvert=false,delayCommit=false,rerank=false;const commits=[],polls=[];
let historyEnabled=false,failHistory=false,failStatus=false,delayStatus=true;const statuses=[];
const document={getElementById:id=>elements[id]??=new Element(),createElement:()=>new Element(),querySelectorAll:s=>s==='.candidate'?elements.candidates.children:[]};
const fetch=async(path,options)=>{
 const body=options?JSON.parse(options.body):{};requests.push({path,body});
 if(path==='/api/status'){if(delayStatus)await new Promise(resolve=>statuses.push(resolve));if(failStatus)throw Error('status network failure');return {ok:true,json:async()=>({csrf:'test',history_enabled:historyEnabled,model:'disabled',engine:'mozc'})};}
 if(path==='/api/history'){if(failHistory)throw Error('history rejected or outcome uncertain');historyEnabled=body.enabled;}
 if(path==='/api/convert'){
  const many=body.reading==='おおい';
  const multi=body.reading==='きょうははれ';
  const cands=body.kind==='sensitive'?[]:many?Array.from({length:12},(_,i)=>({text:`候補${i+1}`})):multi?[{text:'今日は晴れ'},{text:'きょうは晴れ'},{text:'今日は晴'}]:[{text:body.reading==='かみ'?'紙':'橋'},{text:'神'}];
  const segments=multi?[{index:0,reading:'きょうは',selected_index:0,selected_text:'今日は',total_candidates:2,candidates:[{text:'今日は'},{text:'きょうは'}]},{index:1,reading:'はれ',selected_index:0,selected_text:'晴れ',total_candidates:2,candidates:[{text:'晴れ'},{text:'晴'}]}]:[{index:0,reading:body.reading,selected_index:0,selected_text:cands[0]?.text||'',total_candidates:cands.length,candidates:cands}];
  const data={revision:++revision,candidates:cands,segments,focused_segment:0,selected_index:0,phase:body.kind==='sensitive'?'suppressed':'base',detail:rerank?'reranking_pending':'ready',base_us:12};
  if(delayConvert)await new Promise(resolve=>deferred.push(resolve));
  return {ok:true,json:async()=>data};
 }
 if(path==='/api/segment'){
  const seg1=[{text:'今日は晴れ'},{text:'今日は晴'}];
  return {ok:true,json:async()=>({revision:++revision,candidates:seg1,segments:[{index:0,reading:'きょうは',selected_index:0,selected_text:'今日は',total_candidates:2,candidates:[{text:'今日は'},{text:'きょうは'}]},{index:1,reading:'はれ',selected_index:0,selected_text:'晴れ',total_candidates:2,candidates:[{text:'晴れ'},{text:'晴'}]}],focused_segment:body.segment,selected_index:0,phase:'base',detail:'segment_editing',base_us:12})};
 }
 if(path==='/api/resize'){
  return {ok:true,json:async()=>({revision:++revision,candidates:[{text:'今日母れ'}],segments:[{index:0,reading:'きょう',selected_index:0,selected_text:'今日',total_candidates:1,candidates:[{text:'今日'}]},{index:1,reading:'ははれ',selected_index:0,selected_text:'母れ',total_candidates:1,candidates:[{text:'母れ'}]}],focused_segment:body.segment,selected_index:0,phase:'base',detail:'segment_editing',base_us:12})};
 }
 if(path==='/api/poll'){await new Promise(resolve=>polls.push(resolve));return {ok:true,json:async()=>({revision:body.revision,candidates:[{text:'神'},{text:'紙'}],phase:'reranked',detail:'ready',base_us:12})};}
 if(path==='/api/commit'&&delayCommit)await new Promise(resolve=>commits.push(resolve));
 return {ok:true,json:async()=>path==='/api/commit'?{text:body.text}:{}};
};
vm.runInNewContext(fs.readFileSync(require.resolve('../web/app.js'),'utf8'),{document,fetch,setTimeout,clearTimeout});
const tick=()=>new Promise(r=>setTimeout(r,5));
function type(text){for(const char of text){const e=elements.reading;e.value+=char;e.selectionStart=e.value.length;e.emit('input',{data:char,inputType:'insertText'});}}
function key(key){elements.reading.emit('keydown',{key})}
(async()=>{
 // Sensitive mode may be enabled before the initial status request returns.
 elements.sensitive.checked=true;elements.sensitive.emit('change');assert.equal(elements.convert.disabled,true);
 delayStatus=false;statuses.shift()();await tick();assert.equal(elements.convert.disabled,true,'startup must respect sensitive mode');assert.equal(elements.phase.textContent,'処理を停止');
 elements.sensitive.checked=false;elements.sensitive.emit('change');await tick();type('konnichiha');assert.equal(elements.reading.value,'こんにちは');
 elements.reading.value='';elements.reading.emit('input',{inputType:'deleteContentBackward'});type('kami');assert.equal(elements.reading.value,'かみ');
 key(' ');await tick();assert.equal(elements.candidates.children.length,2);key('ArrowDown');key('Enter');await tick();assert.equal(elements.result.value,'神');assert.equal(elements.reading.value,'');
 type('kami');key(' ');await tick();key('Enter');await tick();assert.equal(elements.result.value,'神紙','second commit appends');assert.equal(requests.filter(x=>x.path==='/api/convert').at(-1).body.context,'神');
 type('hashi');key(' ');await tick();key('Escape');assert.equal(elements.reading.value,'はし');assert.equal(elements.candidates.children.length,0);
 delayConvert=true;key(' ');await tick();elements.reading.value='あめ';elements.reading.emit('input',{inputType:'insertFromPaste'});deferred.shift()();await tick();assert.equal(elements.candidates.children.length,0,'stale conversion ignored');delayConvert=false;
 elements.reading.emit('compositionstart');elements.reading.value='kami';elements.reading.emit('input',{data:'kami',isComposing:true});key('Enter');assert.equal(elements.reading.value,'kami','native composition untouched');elements.reading.emit('compositionend');
 elements.sensitive.checked=true;elements.sensitive.emit('change');await tick();const sensitive=requests.filter(x=>x.path==='/api/convert').at(-1).body;assert.equal(sensitive.reading,'');assert.equal(sensitive.context,'');assert.equal(sensitive.kind,'sensitive');assert.equal(elements.result.value,'');assert.equal(elements.reading.disabled,true);

 elements.sensitive.checked=false;elements.sensitive.emit('change');await tick();
 function replaceReading(value){elements.reading.value=value;elements.reading.selectionStart=value.length;elements.reading.emit('input',{inputType:'insertFromPaste'});}
 // A 256-code-point bound must preserve a complete emoji at the cut boundary.
 elements.result.value='before'+'🐸'+'あ'.repeat(255);elements.context.value='optional';replaceReading('かみ');key(' ');await tick();
 const bounded=requests.filter(x=>x.path==='/api/convert').at(-1).body.context;
 assert.equal(Array.from(bounded).length,256);assert.equal(bounded,'🐸'+'あ'.repeat(255));
 key('Escape');elements.result.value='';elements.context.value='';
 // A poll already in flight may finish after keyboard selection, but must not reorder it.
 rerank=true;replaceReading('かみ');key(' ');await tick();await new Promise(r=>setTimeout(r,35));assert.equal(polls.length,1);
 key('ArrowDown');assert.equal(elements.candidates.children[1].attributes['aria-selected'],'true');polls.shift()();await tick();
 assert.equal(elements.candidates.children[1].children[0].textContent,'神');assert.equal(elements.candidates.children[1].attributes['aria-selected'],'true');
 key('Enter');await tick();assert.equal(elements.result.value,'神');
 // Tabbing onto a button freezes the list too; arrow navigation returns focus to the reading.
 replaceReading('かみ');key(' ');await tick();await new Promise(r=>setTimeout(r,35));assert.equal(polls.length,1);
 const focused=elements.candidates.children[1];focused.focus();assert.equal(focused.attributes['aria-selected'],'true');polls.shift()();await tick();
 assert.equal(elements.candidates.children[1],focused,'focused candidate is not replaced by poll');
 focused.emit('keydown',{key:'ArrowUp'});assert.equal(document.activeElement,elements.reading);assert.equal(elements.candidates.children[0].attributes['aria-selected'],'true');
 key('Escape');rerank=false;
 // A submitted commit may complete while the user is composing the next word.
 elements.result.value='';replaceReading('かみ');key(' ');await tick();delayCommit=true;key('Enter');await tick();assert.equal(commits.length,1);
 replaceReading('あめ');commits.shift()();await tick();assert.equal(elements.reading.value,'あめ','new reading survives delayed commit');assert.equal(elements.result.value,'紙','submitted commit appended once');assert.equal(elements.candidates.children.length,0);
 // Entering sensitive mode invalidates even a commit response already in flight.
 delayCommit=false;replaceReading('かみ');key(' ');await tick();delayCommit=true;key('Enter');await tick();assert.equal(commits.length,1);
 elements.sensitive.checked=true;elements.sensitive.emit('change');commits.shift()();await tick();assert.equal(elements.result.value,'','old sensitive-era response cannot repopulate scratchpad');assert.equal(elements.reading.value,'');assert.equal(elements.candidates.children.length,0);

 // Failed disable reconciles the checkbox with the backend's still-enabled setting.
 delayCommit=false;elements.sensitive.checked=false;elements.sensitive.emit('change');await tick();
 elements.history.checked=true;elements.history.emit('change');await tick();assert.equal(historyEnabled,true);assert.equal(elements.history.checked,true);
 replaceReading('かみ');key(' ');await tick();
 failHistory=true;delayStatus=true;elements.history.checked=false;elements.history.emit('change');await tick();
 const beforePending=requests.filter(x=>['/api/convert','/api/commit'].includes(x.path)).length;
 key(' ');key('Enter');await tick();assert.equal(requests.filter(x=>['/api/convert','/api/commit'].includes(x.path)).length,beforePending,'no conversion or commit while setting pending');assert.equal(elements.convert.disabled,true);
 delayStatus=false;statuses.shift()();await tick();assert.equal(elements.history.checked,true,'failed disable must not show learning off');assert.equal(elements.history.indeterminate,false);assert.equal(elements.convert.disabled,false);assert.match(elements.error.textContent,/変更できません/);
 // If both the mutation outcome and status are unknown, stay blocked with indeterminate state.
 failStatus=true;elements.history.checked=false;elements.history.emit('change');await tick();assert.equal(elements.history.checked,true);assert.equal(elements.history.indeterminate,true);assert.equal(elements.convert.disabled,true);
 const beforeUncertain=requests.filter(x=>['/api/convert','/api/commit'].includes(x.path)).length;
 key(' ');key('Enter');await tick();assert.equal(requests.filter(x=>['/api/convert','/api/commit'].includes(x.path)).length,beforeUncertain,'unknown learning state must block keyboard actions');assert.match(elements.error.textContent,/停止/);
 // Retrying is allowed and unblocks only after a confirmed successful write.
 failHistory=false;failStatus=false;elements.history.checked=false;elements.history.emit('change');await tick();assert.equal(historyEnabled,false);assert.equal(elements.history.checked,false);assert.equal(elements.history.indeterminate,false);assert.equal(elements.convert.disabled,false);
 // Pagination (>8 candidates) and multi-segment / boundary resize controls.
 replaceReading('おおい');key(' ');await tick();
 assert.equal(elements.candidates.children.length,8,'first page renders 8 candidates');
 assert.equal(elements.pager.hidden,false,'pager visible when >8 candidates');
 assert.match(elements['page-info'].textContent,/1 \/ 2 ページ（全 12 件）/);
 key('PageDown');assert.equal(elements.candidates.children.length,4,'second page renders remaining 4 candidates');
 assert.equal(elements.candidates.children[0].children[0].textContent,'候補9');
 key('PageUp');assert.equal(elements.candidates.children.length,8);
 key('Escape');
 replaceReading('きょうははれ');key(' ');await tick();
 assert.equal(elements['segment-bar'].hidden,false,'segment bar visible for multi-segment conversion');
 assert.equal(elements.segments.children.length,2);
 key('ArrowRight');await tick();
 assert.equal(requests.at(-1).path,'/api/segment');
 assert.equal(requests.at(-1).body.segment,1);
 assert.equal(elements.phase.textContent,'文節調整中');
 elements.reading.emit('keydown',{key:'ArrowLeft',shiftKey:true});await tick();
 assert.equal(requests.at(-1).path,'/api/resize');
 assert.equal(requests.at(-1).body.delta,-1);
 assert.equal(elements.segments.children[0].children[1].textContent,'きょう');
 key('Escape');
 assert.ok(requests.some(x=>x.path==='/api/cancel'));console.log('Frontend interaction, pagination, segment editing, Unicode bounds, delayed AI/commit, history failure reconciliation and sensitive startup tests passed');
})().catch(e=>{console.error(e);process.exitCode=1});
