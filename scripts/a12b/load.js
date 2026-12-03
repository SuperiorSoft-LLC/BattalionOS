// CRUD load against the real Starbase collection API, through caddy.
// usage: node load.js <seconds> <workers>   (run inside the test network)
const http=require('http');const T=+process.argv[2]*1000,C=+process.argv[3];
const HOST=process.env.HOST||'bos-test-a12b-caddy',BASE='/api/v1/c';
const agent=new http.Agent({keepAlive:true,maxSockets:C+2});
let n=0,err=0,codes={};const end=Date.now()+T;let tok='';let idem=0;
function req(m,p,b,extra){return new Promise(res=>{const h={'content-type':'application/json',...(tok?{authorization:'Bearer '+tok}:{}),...(extra||{})};
 const r=http.request({host:HOST,port:80,path:p,method:m,agent,headers:h},x=>{let d='';x.on('data',c=>d+=c);x.on('end',()=>{n++;codes[x.statusCode]=(codes[x.statusCode]||0)+1;if(x.statusCode>=400)err++;let j={};try{j=d?JSON.parse(d):{}}catch(e){}res({s:x.statusCode,j})})});
 r.on('error',()=>{err++;res({s:0,j:{}})});if(b)r.write(JSON.stringify(b));r.end()})}
const key=()=>'k'+process.pid+'-'+(idem++)+'-'+Math.random().toString(36).slice(2);
async function w(){while(Date.now()<end){
 const o=await req('POST',BASE+'/posts',{title:'t'+Math.random(),body:'x'.repeat(2000)},{'idempotency-key':key()});
 await req('GET',BASE+'/posts?limit=50');
 if(o.j.id){await req('PATCH',BASE+'/posts/'+o.j.id,{title:'u',body:'y'.repeat(2000)},{'idempotency-key':key()});await req('DELETE',BASE+'/posts/'+o.j.id,null,{'idempotency-key':key()})}}}
(async()=>{const s=await req('POST',BASE+'/members/auth/signup',{email:'load'+Date.now()+'@x.co',password:'correct horse battery'});tok=s.j.access_token;
 if(!tok){console.log(JSON.stringify({fatal:'no token',status:s.s}));process.exit(1)}
 n=0;err=0;codes={};
 await Promise.all(Array.from({length:C},w));console.log(JSON.stringify({requests:n,errors:err,rps:Math.round(n/(T/1000)),codes}))})();
