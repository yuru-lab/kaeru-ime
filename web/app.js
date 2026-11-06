'use strict';
const $=id=>document.getElementById(id);
let token='', revision=0, epoch=0, timer=null;
let network=Promise.resolve();
function api(path,body,stillCurrent=()=>true){const perform=async()=>{if(!stillCurrent())throw Error('superseded');const response=await fetch(path,{method:'POST',headers:{'Content-Type':'application/json','X-CSRF-Token':token},body:JSON.stringify(body)});const data=await response.json();if(!response.ok)throw Error(data.error||'処理できませんでした');return data;};const result=network.then(perform);network=result.catch(()=>{});return result;}
function error(message){$('error').textContent=message;$('error').hidden=!message;}
function paint(snapshot){
  revision=snapshot.revision;
  $('base-time').textContent=`${(snapshot.base_us/1000).toFixed(2)} ms`;
  const phases={base:'辞書候補',reranked:snapshot.detail==='context_rule_test_double_not_ai'?'文脈ルールで再順位付け':'ローカルモデルで再順位付け',suppressed:'機密入力を除外',committed:'確定済み'};
  $('phase').textContent=snapshot.detail==='deadline_fallback'?'期限切れ · 辞書候補を維持':phases[snapshot.phase]||snapshot.phase;
  $('candidates').replaceChildren();$('empty').hidden=snapshot.phase!=='suppressed';
  snapshot.candidates.forEach((candidate,index)=>{const button=document.createElement('button');button.className='candidate';const word=document.createElement('span');word.textContent=candidate.text;const number=document.createElement('small');number.textContent=index+1;button.append(word,number);button.addEventListener('click',()=>commit(candidate.text,snapshot.revision));$('candidates').append(button);});
}
async function commit(text,rev){
  const mine=++epoch;clearTimeout(timer);
  try{const result=await api('/api/commit',{revision:rev,text});if(mine!==epoch)return;$('result').value=result.text;$('phase').textContent='確定済み';document.querySelectorAll('.candidate').forEach(b=>b.disabled=true);error('');}catch(e){if(mine===epoch)error('候補が更新されました。もう一度変換してください。');}
}
async function convert(){
  const mine=++epoch;clearTimeout(timer);error('');
  const sensitive=$('sensitive').checked;
  const request={reading:sensitive?'':$('reading').value,context:sensitive?'':$('context').value,kind:sensitive?'sensitive':'normal',private:$('private').checked};
  try{
    const snapshot=await api('/api/convert',request,()=>mine===epoch);if(mine!==epoch)return;paint(snapshot);
    if(snapshot.detail!=='reranking_pending')return;
    const poll=async()=>{try{const next=await api('/api/poll',{revision:snapshot.revision},()=>mine===epoch);if(mine!==epoch)return;paint(next);if(next.detail==='reranking_pending')timer=setTimeout(poll,5);}catch(e){if(mine===epoch)error('別の変換が始まりました。もう一度変換してください。');}};
    timer=setTimeout(poll,5);
  }catch(e){if(mine===epoch)error(e.message);}
}
$('convert').addEventListener('click',convert);
$('reading').addEventListener('keydown',e=>{if(e.key==='Enter'&&!e.isComposing){e.preventDefault();convert();}});
// Editing invalidates displayed choices immediately. Do not allow an old selection
// or an old asynchronous response to replace a newer composition.
for(const id of ['reading','context'])$(id).addEventListener('input',()=>{epoch++;clearTimeout(timer);$('candidates').replaceChildren();$('phase').textContent='変換待ち';});
document.querySelectorAll('[data-reading]').forEach(button=>button.addEventListener('click',()=>{$('reading').value=button.dataset.reading;$('context').value=button.dataset.context;convert();}));
$('private').addEventListener('change',convert);
$('sensitive').addEventListener('change',()=>{const active=$('sensitive').checked;$('reading').disabled=active;$('context').disabled=active;$('reading').value='';$('context').value='';$('result').value='';convert();});
$('history').addEventListener('change',async()=>{try{await api('/api/history',{enabled:$('history').checked});await convert();}catch(e){error(e.message);}});
$('clear-history').addEventListener('click',async()=>{try{await api('/api/history/clear',{});$('result').value='';await convert();}catch(e){error(e.message);}});
async function init(){try{const response=await fetch('/api/status');if(!response.ok)throw Error('サーバーに接続できません');const status=await response.json();token=status.csrf;$('history').checked=status.history_enabled;const demo=status.model==='context_rule_test_double_not_ai';$('model-title').textContent=demo?'文脈ルールで再順位付け':status.model==='disabled'?'AI 補助は未接続':'ローカルモデルを試験中';if(!demo&&status.model!=='disabled')$('scope-note').textContent='Mozc・OS 入力欄は未接続。モデルは互換性実験中。速度・精度は未検証です。';$('model-description').textContent=demo?'動作確認用ルール。学習済み AI ではありません':status.model==='disabled'?'現在は辞書のみで動作':'CPU 実行アダプター・精度は未検証';await convert();}catch(e){error(e.message);$('convert').disabled=true;}}
init();
