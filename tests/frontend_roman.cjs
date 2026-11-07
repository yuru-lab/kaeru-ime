const assert = require('node:assert/strict');
const {romanToKana:r}=require('../web/app.js');
for(const [input,expected] of Object.entries({kami:'かみ',nihongo:'にほんご',konnichiha:'こんにちは',gakkou:'がっこう',shinbun:'しんぶん',"kan'i":'かんい',kyouhaame:'きょうはあめ',shashin:'しゃしん',matcha:'まっちゃ',kanpai:'かんぱい',kannji:'かんじ',konnyaku:'こんにゃく',fa:'ふぁ',xya:'ゃ','はし':'はし','KAMI':'かみ'})) assert.equal(r(input,true),expected,input);
assert.equal(r('n'),'n');assert.equal(r('n',true),'ん');assert.equal(r('ky'),'ky');
console.log('Roman conversion cases passed');
