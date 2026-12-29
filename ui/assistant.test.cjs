const test=require('node:test'),assert=require('node:assert/strict');
const ask=require('./assistant.cjs');
const input={url:'https://example.test/v1/',models:['a','b'],messages:[],tools:[]};
const reply=(message,status=200)=>({ok:status<400,status,json:async()=>({choices:[{message}]})});
test('A busy model hands over to the next one',async()=>{
  const seen=[];
  const out=await ask(input,async(url,o)=>{
    const {model}=JSON.parse(o.body);seen.push(url,model);
    return model==='a'?reply(null,429):reply({content:' Hi ',tool_calls:[{function:{name:'open_app',arguments:'{"name":"x"}'}},{function:{name:'bad',arguments:'{'}}]});
  });
  assert.deepEqual(seen,['https://example.test/v1/chat/completions','a','https://example.test/v1/chat/completions','b']);
  assert.deepEqual(out,{text:'Hi',calls:[{name:'open_app',args:{name:'x'}}]});
});
test('Reports the reason when no model answers',async()=>{
  await assert.rejects(ask(input,async()=>reply(null,429)),/busy/);
  await assert.rejects(ask(input,async()=>reply({content:''})),/empty/);
  await assert.rejects(ask(input,async()=>{throw Error('secret detail');}),/^Error: network$/);
});
test('Unencrypted requests stay on this PC',async()=>{
  for(const url of ['http://example.test/v1','http://localhost.example.test','file:///c:/x'])
    await assert.rejects(ask({...input,url},()=>assert.fail()),/address/);
  await ask({...input,url:'http://127.0.0.1:11434/v1'},async()=>reply({content:'ok'}));
});
