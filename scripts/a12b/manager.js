// Placeholder for the manager: holds a 40 MB buffer and touches it every second.
const b=Buffer.alloc(40*1024*1024,1);setInterval(()=>{for(let i=0;i<b.length;i+=4096)b[i]=(b[i]+1)&255},1000);
