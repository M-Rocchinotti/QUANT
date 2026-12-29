'use strict';
// Sends one chat request. The free service limits each model on its own, so a
// busy or missing model hands over to the next one.
async function ask({url,models,messages,tools},request=fetch) {
  const {protocol,hostname}=new URL(url);
  const local=['localhost','127.0.0.1','[::1]'].includes(hostname);
  if(protocol!=='https:'&&!(protocol==='http:'&&local))throw Error('address');
  let last='network';
  for(const model of models) {
    try {
      const result=await request(url.replace(/\/+$/,'')+'/chat/completions',{
        method:'POST',redirect:'error',signal:AbortSignal.timeout(local?120000:25000),
        headers:{'content-type':'application/json'},
        body:JSON.stringify({model,messages,tools,temperature:0.2,max_tokens:2000})
      });
      if(!result.ok){last=result.status===429?'busy':'HTTP '+result.status;continue;}
      const message=(await result.json()).choices?.[0]?.message;
      const text=typeof message?.content==='string'?message.content.trim():'';
      const calls=(Array.isArray(message?.tool_calls)?message.tool_calls:[]).slice(0,8).flatMap(c=>{
        try{return [{name:String(c.function.name),args:JSON.parse(c.function.arguments||'{}')}];}catch{return [];}
      });
      if(text||calls.length)return {text:text.slice(0,8000),calls};
      last='empty';
    }catch(e){last=e?.name==='TimeoutError'?'timeout':'network';}
  }
  throw Error(last);
}
module.exports=ask;
if(!module.parent) {
  const input=JSON.parse(require('node:fs').readFileSync(0,'utf8'));
  ask(input).then(data=>process.stdout.write(JSON.stringify(data))).catch(e=>{
    process.stdout.write(JSON.stringify({error:/^(HTTP \d+|busy|address|empty|timeout)$/.test(e.message)?e.message:'network'}));
  });
}
