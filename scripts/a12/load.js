const http=require('http');const T=+process.argv[2]*1000,C=+process.argv[3];const agent=new http.Agent({keepAlive:true,maxSockets:C});
let n=0,err=0;const end=Date.now()+T;
function req(m,p,b){return new Promise(res=>{const r=http.request({host:'bos-test-a12-caddy',port:80,path:p,method:m,agent,headers:{'content-type':'application/json'}},x=>{let d='';x.on('data',c=>d+=c);x.on('end',()=>{n++;if(x.statusCode>=400)err++;res(d?JSON.parse(d):{})})});r.on('error',()=>{err++;res({})});if(b)r.write(JSON.stringify(b));r.end()})}
async function w(){while(Date.now()<end){const o=await req('POST','/api/posts',{title:'t'+Math.random(),body:'x'.repeat(2000)});await req('GET','/api/posts');if(o.id){await req('PUT','/api/posts/'+o.id,{title:'u',body:'y'.repeat(2000)});await req('DELETE','/api/posts/'+o.id)}}}
Promise.all(Array.from({length:C},w)).then(()=>console.log(JSON.stringify({requests:n,errors:err,rps:Math.round(n/(T/1000))})));
