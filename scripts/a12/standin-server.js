const http=require('http');const {Pool}=require('pg');
const pool=new Pool({connectionString:process.env.DATABASE_URL,max:5});
(async()=>{await pool.query('create table if not exists posts(id serial primary key,title text,body text,created timestamptz default now())')})();
const send=(r,c,o)=>{r.writeHead(c,{'content-type':'application/json'});r.end(JSON.stringify(o))};
http.createServer(async(q,r)=>{let b='';for await(const c of q)b+=c;const u=q.url;
try{
if(u==='/api/health')return send(r,200,{ok:1});
if(q.method==='POST'&&u==='/api/posts'){const j=JSON.parse(b);const x=await pool.query('insert into posts(title,body) values($1,$2) returning *',[j.title,j.body]);return send(r,201,x.rows[0])}
if(q.method==='GET'&&u==='/api/posts'){const x=await pool.query('select * from posts order by id desc limit 50');return send(r,200,x.rows)}
const m=u.match(/^\/api\/posts\/(\d+)$/);
if(m&&q.method==='PUT'){const j=JSON.parse(b);const x=await pool.query('update posts set title=$1,body=$2 where id=$3 returning *',[j.title,j.body,m[1]]);return send(r,200,x.rows[0]||{})}
if(m&&q.method==='DELETE'){await pool.query('delete from posts where id=$1',[m[1]]);return send(r,200,{})}
send(r,404,{})}catch(e){send(r,500,{e:String(e)})}}).listen(3000);
