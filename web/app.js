'use strict';
// Convert incrementally, retaining unfinished syllables until the next keystroke.
function romanToKana(input, finish = false) {
  const map = {a:'あ',i:'い',u:'う',e:'え',o:'お',ka:'か',ki:'き',ku:'く',ke:'け',ko:'こ',sa:'さ',si:'し',shi:'し',su:'す',se:'せ',so:'そ',ta:'た',ti:'ち',chi:'ち',tu:'つ',tsu:'つ',te:'て',to:'と',na:'な',ni:'に',nu:'ぬ',ne:'ね',no:'の',ha:'は',hi:'ひ',hu:'ふ',fu:'ふ',he:'へ',ho:'ほ',ma:'ま',mi:'み',mu:'む',me:'め',mo:'も',ya:'や',yu:'ゆ',yo:'よ',ra:'ら',ri:'り',ru:'る',re:'れ',ro:'ろ',wa:'わ',wo:'を',wi:'うぃ',we:'うぇ',ga:'が',gi:'ぎ',gu:'ぐ',ge:'げ',go:'ご',za:'ざ',zi:'じ',ji:'じ',zu:'ず',ze:'ぜ',zo:'ぞ',da:'だ',di:'ぢ',du:'づ',de:'で',do:'ど',ba:'ば',bi:'び',bu:'ぶ',be:'べ',bo:'ぼ',pa:'ぱ',pi:'ぴ',pu:'ぷ',pe:'ぺ',po:'ぽ',va:'ゔぁ',vi:'ゔぃ',vu:'ゔ',ve:'ゔぇ',vo:'ゔぉ',fa:'ふぁ',fi:'ふぃ',fe:'ふぇ',fo:'ふぉ',she:'しぇ',je:'じぇ',che:'ちぇ',thi:'てぃ',dhi:'でぃ',twu:'とぅ',dwu:'どぅ','-':'ー',',':'、','.':'。','[':'「',']':'」'};
  for (const [prefix,kana] of Object.entries({ky:'き',gy:'ぎ',sy:'し',sh:'し',zy:'じ',jy:'じ',j:'じ',ty:'ち',ch:'ち',cy:'ち',dy:'ぢ',ny:'に',hy:'ひ',by:'び',py:'ぴ',my:'み',ry:'り'})) for(const [vowel,small] of Object.entries({a:'ゃ',u:'ゅ',o:'ょ'})) map[prefix+vowel]=kana+small;
  for(const prefix of ['x','l']) for(const [r,k] of Object.entries({a:'ぁ',i:'ぃ',u:'ぅ',e:'ぇ',o:'ぉ',ya:'ゃ',yu:'ゅ',yo:'ょ',tu:'っ',tsu:'っ',wa:'ゎ'})) map[prefix+r]=k;
  let out='', rest=input;
  while(rest){
    const lower=rest.toLowerCase();
    if(lower.startsWith("n'")){out+='ん';rest=rest.slice(2);continue;}
    if(lower.startsWith('nn')){out+='ん';rest=rest.slice(/^nn[aiueoy]/.test(lower)?1:2);continue;}
    if(/^n([^aiueoyn]|$)/.test(lower) && (lower.length>1||finish)){out+='ん';rest=rest.slice(1);continue;}
    if(lower.startsWith('tch')){out+='っ';rest=rest.slice(1);continue;}
    if(/^([bcdfghjklmpqrstvwxyz])\1/.test(lower)){out+='っ';rest=rest.slice(1);continue;}
    let found=false;
    for(let n=Math.min(4,rest.length);n>0;n--) if(map[lower.slice(0,n)]){out+=map[lower.slice(0,n)];rest=rest.slice(n);found=true;break;}
    if(!found){out+=rest[0];rest=rest.slice(1);}
  }
  return out;
}
if (typeof module !== 'undefined') module.exports = {romanToKana};
if (typeof document !== 'undefined') {
const $=id=>document.getElementById(id);
let commitPending=false, sensitiveEpoch=0;
let historyConfirmed=false, historyBlocked=true, historyPending=false;
function syncControls(){
  $('convert').disabled=!ready||historyBlocked||$('sensitive').checked;
  $('history').disabled=!ready||historyPending;
  $('history').indeterminate=historyBlocked&&!historyPending;
}
async function readStatus(){const response=await fetch('/api/status');if(!response.ok)throw Error('サーバーに接続できません');const status=await response.json();if(typeof status.history_enabled!=='boolean')throw Error('学習設定を確認できません');return status;}
let token='', epoch=0, timer=null, snapshot=null, selected=0, navigating=false, composing=false, busy=false, ready=false;
let network=Promise.resolve();
let romanBuffer='', romanBase='', lastTypedValue='';
function resetRoman(){romanBuffer='';romanBase='';lastTypedValue='';}
function api(path,body,stillCurrent=()=>true){const perform=async()=>{if(!stillCurrent())throw Error('superseded');const response=await fetch(path,{method:'POST',headers:{'Content-Type':'application/json','X-CSRF-Token':token},body:JSON.stringify(body)});const data=await response.json();if(!response.ok)throw Error(data.error||'処理できませんでした');return data;};const result=network.then(perform);network=result.catch(()=>{});return result;}
function error(message){$('error').textContent=message;$('error').hidden=!message;}
function invalidate(label='入力中'){const hadWork=!!snapshot||busy;epoch++;if(hadWork&&ready)api('/api/cancel',{}).catch(()=>{});clearTimeout(timer);snapshot=null;selected=0;navigating=false;busy=false;$('candidates').replaceChildren();$('reading').removeAttribute('aria-activedescendant');$('reading').setAttribute('aria-expanded','false');$('phase').textContent=label;}
function freezeSelection(index){
  navigating=true;clearTimeout(timer);selected=index;
  document.querySelectorAll('.candidate').forEach((button,i)=>{button.className='candidate'+(i===selected?' selected':'');button.setAttribute('aria-selected',String(i===selected));});
  $('reading').setAttribute('aria-activedescendant',`candidate-${selected}`);
}
function paint(next){
  snapshot=next;
  $('base-time').textContent=`${((next.base_us||0)/1000).toFixed(2)} ms`;
  const phases={base:'辞書候補',reranked:next.detail==='context_rule_test_double_not_ai'?'文脈ルール適用':'AI 補助を反映',suppressed:'処理を停止',committed:'確定済み'};
  $('phase').textContent=next.detail==='deadline_fallback'?'辞書候補を維持':phases[next.phase]||next.phase;
  $('candidates').replaceChildren();$('empty').hidden=next.phase!=='suppressed';
  next.candidates.forEach((candidate,index)=>{const button=document.createElement('button');button.className='candidate'+(index===selected?' selected':'');button.id=`candidate-${index}`;button.setAttribute('role','option');button.setAttribute('aria-selected',String(index===selected));const word=document.createElement('span');word.textContent=candidate.text;const number=document.createElement('small');number.textContent=index+1;button.append(word,number);button.addEventListener('pointerdown',()=>freezeSelection(index));button.addEventListener('focus',()=>freezeSelection(index));button.addEventListener('keydown',e=>{if([' ','ArrowDown','ArrowUp','Enter','Escape'].includes(e.key)){handleReadingKey(e);$('reading').focus();}});button.addEventListener('click',()=>commit(candidate.text,next.revision));$('candidates').append(button);});
  $('reading').setAttribute('aria-expanded',String(next.candidates.length>0));
  if(next.candidates.length)$('reading').setAttribute('aria-activedescendant',`candidate-${selected}`);
}
function move(delta){if(!snapshot?.candidates.length)return;navigating=true;clearTimeout(timer);selected=(selected+delta+snapshot.candidates.length)%snapshot.candidates.length;paint(snapshot);}
async function commit(text,rev){
  if(historyBlocked||commitPending||busy||!snapshot||snapshot.revision!==rev)return;
  const mine=++epoch, privacyVersion=sensitiveEpoch;clearTimeout(timer);busy=true;commitPending=true;
  document.querySelectorAll('.candidate').forEach(b=>b.disabled=true);
  try{const result=await api('/api/commit',{revision:rev,text},()=>mine===epoch);if(privacyVersion!==sensitiveEpoch)return;$('result').value+=result.text;if(mine===epoch){$('reading').value='';resetRoman();invalidate('確定済み');error('');$('reading').focus();}}catch(e){if(mine===epoch){busy=false;paint(snapshot);error('確定できませんでした。もう一度変換してください。');}}finally{commitPending=false;}
}
async function convert(){
  if(!ready||historyBlocked||busy||commitPending)return;
  const reading=romanToKana($('reading').value,true);$('reading').value=reading;resetRoman();
  invalidate('変換中');const mine=epoch;error('');
  const sensitive=$('sensitive').checked;
  if(!reading.trim()&&!sensitive){$('phase').textContent='入力待ち';return;}
  busy=true;
  const context=Array.from([$('context').value,Array.from($('result').value).slice(-256).join('')].filter(Boolean).join('\n')).slice(-256).join('');
  const request={reading:sensitive?'':reading,context:sensitive?'':context,kind:sensitive?'sensitive':'normal',private:$('private').checked};
  try{
    const next=await api('/api/convert',request,()=>mine===epoch);if(mine!==epoch)return;busy=false;paint(next);
    if(next.detail!=='reranking_pending')return;
    const poll=async()=>{try{const latest=await api('/api/poll',{revision:next.revision},()=>mine===epoch&&!navigating);if(mine!==epoch||navigating)return;paint(latest);if(latest.detail==='reranking_pending')timer=setTimeout(poll,25);}catch(e){if(mine===epoch&&!navigating)error('候補を更新できませんでした。表示中の候補を選べます。');}};
    timer=setTimeout(poll,25);
  }catch(e){if(mine===epoch){busy=false;error(e.message);$('phase').textContent='再試行できます';}}
}
$('convert').addEventListener('click',()=>{if(snapshot?.candidates.length)move(1);else convert();$('reading').focus();});
$('reading').addEventListener('compositionstart',()=>{composing=true;resetRoman();invalidate();});
$('reading').addEventListener('compositionend',()=>{composing=false;invalidate();});
$('reading').addEventListener('input',e=>{
  invalidate();error('');
  if(composing||e.isComposing||e.inputType==='insertCompositionText'||e.inputType==='insertFromComposition')return;
  const field=$('reading'),position=field.selectionStart;
  if(e.inputType==='insertText'&&e.data&&/^[a-zA-Z'-]+$/.test(e.data)&&position===field.value.length){
    const previous=field.value.slice(0,-e.data.length);
    if(previous!==lastTypedValue){romanBase=previous;romanBuffer='';}
    romanBuffer+=e.data;field.value=romanBase+romanToKana(romanBuffer);lastTypedValue=field.value;
    field.setSelectionRange(field.value.length,field.value.length);
  }else{
    resetRoman();const prefix=romanToKana(field.value.slice(0,position));
    field.value=prefix+field.value.slice(position);field.setSelectionRange(prefix.length,prefix.length);
  }
});
function handleReadingKey(e){
  if(composing||e.isComposing||e.keyCode===229||e.ctrlKey||e.metaKey||e.altKey)return;
  if(e.key==='Escape'){e.preventDefault();resetRoman();invalidate('入力中');error('');return;}
  if([' ','ArrowDown','ArrowUp'].includes(e.key)){e.preventDefault();if(snapshot?.candidates.length)move(e.key==='ArrowUp'?-1:1);else convert();return;}
  if(e.key==='Enter'){e.preventDefault();if(snapshot?.candidates.length)commit(snapshot.candidates[selected].text,snapshot.revision);else convert();}
}
$('reading').addEventListener('keydown',handleReadingKey);
for(const id of ['context','result'])$(id).addEventListener('input',()=>invalidate());
document.querySelectorAll('[data-reading]').forEach(button=>button.addEventListener('click',()=>{invalidate();resetRoman();$('reading').value=button.dataset.reading;$('context').value=button.dataset.context;convert();$('reading').focus();}));
$('private').addEventListener('change',()=>{invalidate();convert();});
$('sensitive').addEventListener('change',()=>{sensitiveEpoch++;resetRoman();invalidate();const active=$('sensitive').checked;for(const id of ['reading','context','result']){$(id).disabled=active;$(id).value='';}syncControls();$('empty').hidden=!active;document.querySelectorAll('[data-reading]').forEach(b=>b.disabled=active);convert();});
$('history').addEventListener('change',async()=>{
  if(!ready||historyPending){$('history').checked=historyConfirmed;return;}
  const requested=$('history').checked;
  historyBlocked=true;historyPending=true;invalidate('学習設定を確認中');syncControls();
  try{
    await api('/api/history',{enabled:requested});
    historyConfirmed=requested;historyBlocked=false;error('');
  }catch(e){
    try{const status=await readStatus();historyConfirmed=status.history_enabled;historyBlocked=false;error('学習設定を変更できませんでした。現在の設定を表示しています。');}
    catch(statusError){error('学習設定を確認できないため、変換・確定を停止しました。学習スイッチで再試行してください。');}
  }finally{
    historyPending=false;$('history').checked=historyConfirmed;syncControls();
    $('phase').textContent=historyBlocked?'設定未確認・変換停止':$('sensitive').checked?'処理を停止':'入力待ち';
  }
});
$('clear-history').addEventListener('click',async()=>{invalidate();try{await api('/api/history/clear',{});convert();}catch(e){error(e.message);}});
async function init(){try{const status=await readStatus();token=status.csrf;historyConfirmed=status.history_enabled;historyBlocked=false;$('history').checked=historyConfirmed;const demo=status.model==='context_rule_test_double_not_ai';$('engine-description').textContent=status.engine==='mozc'?'Mozc 日本語変換':'試作用の小さな辞書';$('model-title').textContent=demo?'文脈ルール':status.model==='disabled'?'AI 補助はオフ':'ローカル AI 補助';$('model-description').textContent=demo?'動作確認用。学習済み AI ではありません':status.model==='disabled'?'辞書だけで変換できます':'速度・精度を検証中';$('scope-note').textContent='この画面の中で試す入力プロトタイプ。OS 全体の入力には未対応です。';ready=true;syncControls();$('phase').textContent=$('sensitive').checked?'処理を停止':'入力待ち';}catch(e){error(e.message);$('convert').disabled=true;}}
syncControls();
init();
}
