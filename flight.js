// Peregrine Falcon. Cubic glass surfaces projected from two articulated wings.
// Points are defined in the gliding pose. The illustration is the no-motion fallback.
(() => {
  'use strict';
  const stage = document.querySelector('.flight');
  const canvas = stage.querySelector('.wingbeat');
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const toggle = document.querySelector('.flight-toggle');
  let paused = reduced.matches;
  const {sin,cos,PI,min,max} = Math;
  const tau = PI*2, period = 5.6, width=1859, height=1038;
  const clamp = v => min(1,max(0,v));
  const ease = v => .5-.5*cos(PI*clamp(v));
  const W = '#ffffff', H = '#edffff', clear='#ffffff00';
  const fixed=(x,y)=>[x,y];

  function beat(t) {
    // The faster power stroke lifts the torso. The wrist unfolds on recovery.
    t=(t+period)%period;
    function stroke(age){
      if(age<0 || age>1.28)return 0;
      return age<.53?ease(age/.53):1-ease((age-.53)/.75);
    }
    return stroke(t-.12)+.84*stroke(t-1.41);
  }
  function pose(t) {
    const phase=t*tau/period, drive=beat(t), lift=beat(t-.13);
    const bank=sin(phase+.55), pitch=-.018*cos(phase)+.017*lift;
    const heave=13*cos(phase-.1)-22*lift;
    const X=15*sin(phase-.4)+10*drive, Y=heave+5;
    const C=cos(pitch),S=sin(pitch);
    function body(x,y) {
      return [X+1460+C*(x-1460)-S*(y-412),Y+412+S*(x-1460)+C*(y-412)];
    }
    // Orthographic camera. Shoulder rotation about the longitudinal axis, then
    // the outer primaries turn around the wrist. The two spans have opposite depth.
    function wing(sign) {
      const near=sign===1;
      const rootX=near?1398:1440, rootY=near?418:467;
      const angle=near?-.265*drive-.023*bank:.207*drive-.066*bank-.082;
      const wrist=(beat(t-.105)-drive)*.39+sin(phase*2)*.026;
      const rewind=max(0,beat(t-.125)-drive);
      const cs=cos(angle), sn=sin(angle), a=.88,b=-.30,c=.367696;
      return function(x,y) {
        const u=x-rootX,v=y-rootY;
        const span=max(0,-sign*(u*.84+v*.54));
        const z=sign*span*(near?.77:1.16);
        const dot=u*a+v*b+z*c;
        let xx=cs*u+sn*(b*z-c*v)+a*dot*(1-cs);
        let yy=cs*v+sn*(c*u-a*z)+b*dot*(1-cs);
        const hand=max(0,span-(near?342:158));
        if(hand>0) {
          const h=hand/(near?535:240);
          const flex=sign*(wrist+.036*drive);
          const main=near?-1:1;
          const ex=main*.91*hand,ey=main*.415*hand;
          // The wrist draws inwards as the primaries push through the air.
          const tuck=near ? .055+.245*(1-(1-drive)**2) : -.11;
          xx+=ex*(cos(flex)-1)+ey*sin(flex)-main*hand*rewind*.28*h+hand*tuck;
          yy+=ey*(cos(flex)-1)-ex*sin(flex)+hand*.052*drive*h;
        }
        return body(rootX+xx,rootY+yy);
      };
    }
    function plume(sign) {
      const curl=sin(phase*2-.65)*12+beat(t-.24)*30-14*drive;
      return (x,y)=>{
        const q=clamp((1260-x)/500);
        return body(x+sign*12*q*sin(phase),y+q*q*(curl+sign*17*(drive-.3)));
      };
    }
    return {body,near:wing(1),far:wing(-1),left:plume(-1),right:plume(1),phase,drive};
  }

  function path(project,points) {
    const p=new Path2D();
    p.moveTo(...project(...points[0]));
    for (let i=1;i<points.length;i++) {
      const a=points[i];
      if(a.length===6)p.bezierCurveTo(...project(a[0],a[1]),...project(a[2],a[3]),...project(a[4],a[5]));
      else if(a.length===4)p.quadraticCurveTo(...project(a[0],a[1]),...project(a[2],a[3]));
      else p.lineTo(...project(a[0],a[1]));
    }
    return p;
  }
  function stops(g,colors){
    colors.forEach((v,i)=>Array.isArray(v)?g.addColorStop(v[0],v[1]):g.addColorStop(i/(colors.length-1),v));
    return g;
  }
  const grad=(a,b,...colors)=>stops(ctx.createLinearGradient(...a,...b),colors);
  const glow=(x,y,r,...colors)=>stops(ctx.createRadialGradient(x,y,0,x,y,r),colors);
  function drawPath(p,fill,line,thickness) {
    if(fill){ctx.fillStyle=fill;ctx.fill(p)}
    if(line){ctx.strokeStyle=line;ctx.lineWidth=thickness;ctx.stroke(p)}
    return p;
  }
  function specular(x,y,r,strength) {
    ctx.save();
    ctx.translate(x,y);
    ctx.globalAlpha=clamp(strength);
    ctx.fillStyle=glow(0,0,r,W,'#ffffff88','#e6faff27',clear);
    ctx.fillRect(-r,-r,2*r,2*r);
    for(let a=0;a<2;a++){
      ctx.scale(1,.075);
      ctx.fillStyle=glow(0,0,r*1.45,W,'#ffffff8a',clear);
      ctx.fillRect(-r*1.5,-r*1.5,r*3,r*3);
      ctx.scale(1,1/.075);ctx.rotate(PI/2);
    }
    ctx.restore();
  }
  function glass(project) {
    return {
      g:(x,y,u,v,...c)=>grad(project(x,y),project(u,v),...c),
      shape:(a,...etc)=>drawPath(path(project,a),...etc),
      line:(a,c,w)=>drawPath(path(project,a),null,c,w)
    };
  }
  function wake({left,right,phase}) {
    // Quadratic slipstreams meet the actual tips of the two tail vanes.
    const {line}=glass(fixed);
    for(let i=0;i<4;i++){
      const [x,y]=i%2?right(865,699):left(746,694);
      const k=30*i-36;
      const a=[[-100,827+k],[344,790+k+14*sin(phase+i),x-294,y+114+i*8,x+112,y-57]];
      line(a,grad([300,0],[x+120,0],clear,'#d6faff94','#ffffffda',clear),i===3?7:2.4);
      const s=(phase*3/tau+i*.29)%1;
      line(a,grad([-400+1490*s,0],[1490*s,0],clear,'#ffffff25',W,clear),i===1?4.3:2.3);
    }
  }
  function lowerWing({far,drive,phase}){
    const {shape,line,g}=glass(far);
    const outline=[[1318,516],[1377,472,1494,399,1545,437],[1600,520,1725,562,1749,684],[1686,605,1456,648,1318,516]];
    const lower=shape(outline,g(1557,484,1514,619,'#5aabff','#0845e6','#1265ff','#56aeff','#e2faff'),H,3);
    ctx.save();ctx.clip(lower);
    shape([[1363,488],[1484,410],[1658,540,1720,574,1758,681],[1656,537,1513,570,1363,488]],g(1517,467,1655,583,'#0323bc','#1358ee','#176aff'));
    shape([[1486,461],[1616,578,1700,522,1752,688],[1777,564,1626,421,1486,407]],g(1541,467,1654,557,'#16b8ff6e','#2896ff72','#e1feff96'));
    shape([[1407,476],[1412,606,1500,583,1640,650],[1364,623,1350,551,1310,541]],'#d0f6ff32');
    line([[1350,568],[1584,655,1631,579,1748,684]],'#bcf7ff7a',5);
    const j=1530+98*cos(phase)-45*drive;
    shape(outline,g(j-100,600,j+72,500,clear,'#f8feff27',clear));
    ctx.restore();
    line(outline,'#ffffffdf',2.15);
  }
  function tail({left,right,drive,phase},back) {
    const p=back?left:right;
    const {shape,line,g}=glass(p);
    const edge=back?
      [[746,694],[921,531,1101,546,1246,454],[1325,491],[1096,567,880,607,746,694]]:
      [[865,699],[1042,600,1132,477,1271,442],[1392,405],[1192,505,1145,604,865,699]];
    const fan=shape(edge,back?g(960,545,995,626,'#d5f3ff','#97d9ff','#1e71ff','#a5ebff',H):
       g(1060,549,1109,614,'#dcffff','#91d0ff','#1755f4','#438fff','#dcfaff'),W,2.2);
    ctx.save();ctx.clip(fan);
    if(back) {
      shape([[750,690],[947,532,1056,584,1234,486],[957,613,908,580,750,690]],g(798,683,1189,510,'#8fd5ff','#143ddb','#1681ff'));
      line([[741,698],[934,552,1101,563,1224,473]],'#dbfaffc9',2.5);
    }else{
      shape([[865,699],[1066,612,1092,530,1295,452],[1209,536,1000,656,865,699]],g(949,671,1225,473,'#77d7ff','#436efe','#002fce'));
      line([[863,700],[1077,620,1110,533,1270,455]],'#bdf8ffbd',2.4);
      shape([[1191,490],[1214,536,1068,602,1020,650],[1150,619,1276,528,1306,433]],'#bae9ff3a');
    }
    const pos=1030+155*sin(phase)-38*drive;
    shape(edge,g(pos-69,540,pos+61,615,clear,'#ffffff70',clear));ctx.restore();
  }
  function torso({body,drive,phase}) {
    const {shape,line,g}=glass(body);
    const edge=[[1102,583],[1181,511,1235,425,1379,375],[1492,346,1593,294,1663,333],[1683,338,1696,353,1690,368],[1676,342,1622,373,1573,427],[1495,513,1400,534,1286,533],[1209,533,1162,549,1102,583]];
    const bird=shape(edge,g(1378,380,1433,524,'#a0edff','#4085fd','#0243ec','#1458ef','#50afff','#c9fcff'),W,3);
    ctx.save();ctx.clip(bird);
    shape([[1114,574],[1282,468,1361,450,1503,384],[1438,490,1312,500,1221,522],[1170,538,1137,558,1114,574]],g(1262,466,1449,432,'#0341df','#0833c9','#1345dc'));
    shape([[1305,409],[1434,368,1557,323,1686,341],[1566,350,1500,449,1370,483],[1449,466,1573,415,1622,392],[1706,351],[1601,264],[1375,343]],g(1485,351,1512,417,'#ccfaff','#74c6ff','#2672fd','#ffffff00'));
    shape([[1505,383],[1552,363,1622,325,1677,348],[1656,345,1608,353,1550,390],[1475,453,1425,460,1370,483]],g(1513,358,1544,426,'#0b1caa','#1660fd','#2e9aff6e'));
    shape([[1292,478],[1342,544,1498,471,1572,423],[1493,530,1308,553,1200,545]],g(1270,497,1471,453,'#9ae8ff26','#b1f8ff0f','#81dbff47'));
    line([[1150,550],[1389,469,1505,361,1691,343]],g(1240,528,1520,371,'#ccfaff','#76d0ff38','#0037ff4a'),3);
    line([[1132,574],[1275,485,1451,600,1573,412],[1642,353,1640,352,1695,360]],'#d4fbff9e',4);
    shape([[1624,345],[1664,341,1686,343,1692,369],[1704,315,1671,326,1624,345]],'#edfaff8f');
    shape([[1645,357],[1668,349,1684,353,1691,368],[1686,350,1676,337,1659,343]],'#0840ce9c');
    line([[1432,363],[1513,353,1585,303,1664,335]],'#fcffffe2',5);
    const r=1513+65*sin(phase+1)-20*drive;
    shape(edge,g(r-56,354,r+65,440,clear,'#c1feff3e',clear));
    ctx.restore();
    line(edge,'#eafeffce',1.9);
    specular(...body(1611,322),20,.28+.64*Math.pow(cos(phase+.17),12));
  }
  function upperWing({near,phase,drive}) {
    const {shape,line,g}=glass(near);
    const tip=[613,26], joint=[888,281], root=[1506,383];
    const leading=[tip,[764,196,1042,135,1242,229],[1365,277,1374,390,...root]];
    const sail=[...leading,[1374,424,1308,457,1205,455],[1049,454,942,363,...joint],[758,224,659,115,...tip]];
    const rim=[tip,[762,205,1052,155,1249,243],[1370,303,1384,389,...root]];
    const boundary=[joint,[1061,345,1233,307,1379,369],[1416,384,1471,392,...root]];
    const wing=shape(sail,g(1038,190,973,406,'#458cff','#1256fa','#032bcd','#1c64fa','#408dff','#addefe'),W,3);
    ctx.save();ctx.clip(wing);
    // The long ridges interlock, exposing a different facet as the wing banks.
    shape([[612,23],[1185,85],[1512,372],[1290,434],[1140,382],[961,299]],g(1129,202,1306,430,'#1678f4','#0124be','#0033cb','#157ffa'));
    shape([...boundary,[1223,424,1139,436,993,384],[943,361,899,308,...joint]],g(1074,304,1053,418,'#0420b7','#0d51ef','#4295ff'));
    shape([tip,[763,209,1040,149,1251,250],[1363,303,1390,387,...root],[1321,355,1037,360,...joint],[704,214,662,115,...tip]],g(1110,186,1062,341,'#0747e8','#0024b7','#0a3bca','#478efa'));
    shape([tip,[764,167,966,170,1084,206],[1136,301,1192,395,1295,444],[1069,512,887,355,...joint],[745,218,657,116,...tip]],g(1021,201,959,387,'#3e92ffad','#79c6ff7a','#a9edff0d'));
    shape([tip,[773,282,1120,229,1234,345],[1172,349,1020,335,...joint],[716,215,639,84,...tip]],g(948,133,895,288,'#2d9fff0d','#6dbfff52','#b5edffad'));
    shape([tip,[731,194,823,293,1084,318],[1048,331,981,299,...joint],[722,202,668,134,...tip]],g(702,95,968,325,'#ebfaffb5','#96ccff44','#77d6ff18'));
    shape([...rim,[1464,235,1322,198,1223,160],[960,114,703,23,...tip]],g(1002,132,960,221,'#f0ffff','#4baaff','#1249fa','#0021bd'));
    shape([tip,[759,176,1098,131,1262,239],[1365,300,1399,370,1453,383],[1407,370,1357,259,1244,237],[1048,140,793,187,...tip]],g(785,126,1324,284,'#76dcff','#fff5ec','#18dafa','#f7faff','#91efff'));
    line(rim,'#aaeaff7a',2.5);
    line(boundary,g(871,280,1437,397,'#7bc9ff',H,'#177cff','#0b31bf36'),2.4);
    line([tip,[770,270,963,335,1136,320]],'#98eaff44',2.2);
    line([[877,303],[1037,475,1189,460,1292,443]],'#ecffffba',3.8);
    shape([[1318,265],[1396,322,1390,396,1507,384],[1456,391,1417,363,1318,265]],'#beffff87');
    const light=993+sin(phase-.62)*267+drive*68;
    shape(sail,g(light-115,355,light+80,253,clear,'#8af3ff1a','#d8ffff42','#bcf7ff0a',clear));
    line(leading,g(832,129,1310,275,'#b8ffff','#fcfff5','#ffffff','#c7faff'),6.2);
    ctx.restore();
    line(sail,g(857,192,1455,381,'#ffffffef','#c8edffdc',W,'#a9edffdd'),2.25);
    const k=.5+.36*sin(phase-.21),n=1-k;
    const interp=(a,b,c,d)=>n*n*n*a+3*n*n*k*b+3*n*k*k*c+k*k*k*d;
    const [a,b,c,d]=[near(...tip),near(764,196),near(1042,135),near(1242,229)];
    specular(interp(a[0],b[0],c[0],d[0]),interp(a[1],b[1],c[1],d[1]),29,.72+.22*cos(phase*3));
  }
  function draw(time) {
    ctx.setTransform(canvas.width/width,0,0,canvas.height/height,0,96*canvas.height/height);
    ctx.clearRect(0,-96,width,height);
    ctx.lineJoin='round';
    ctx.lineCap='round';
    const bird=pose(time);
    wake(bird);
    lowerWing(bird);
    tail(bird,true);
    torso(bird);
    tail(bird,false);
    upperWing(bird);
    stage.classList.add('flying');
  }
  let frame=0, elapsed=0, last=0, onscreen=true;
  function size() {
    const resolution=min(2,max(1.45,devicePixelRatio||1),2340/stage.offsetWidth);
    const w=Math.round(stage.offsetWidth*resolution), h=Math.round(stage.offsetHeight*height/846*resolution);
    if (w&&h&&(canvas.width!==w||canvas.height!==h)) {
      canvas.width=w;
      canvas.height=h;
      if (!paused || stage.classList.contains('flying')) draw(elapsed);
    }
  }
  function loop(now) {
    const dt=now-last;
    if(!last||dt>=1000/60-1.2) {
      if(last)elapsed=(elapsed+min(.075,dt/1000))%period;
      last=now;
      draw(elapsed);
    }
    frame=requestAnimationFrame(loop);
  }
  function sync() {
    cancelAnimationFrame(frame);
    last=0;
    toggle.hidden=false;
    toggle.classList.toggle('paused',paused);
    toggle.title=paused?'播放飞行动画':'暂停飞行动画';
    toggle.setAttribute('aria-label',toggle.title);
    toggle.querySelector('use').setAttribute('href', paused?'#i-play':'#i-pause');
    if(!paused && onscreen && !document.hidden) {
      size();
      frame=requestAnimationFrame(loop);
    }
  }
  new ResizeObserver(size).observe(stage);
  new IntersectionObserver(entries=>{onscreen=entries[0].isIntersecting;sync()}).observe(stage);
  toggle.addEventListener('click',()=>{paused=!paused;sync()});
  reduced.addEventListener('change',()=>{
    paused=reduced.matches;
    if(paused)stage.classList.remove('flying');
    sync();
  });
  document.addEventListener('visibilitychange',sync);
  sync();
})();
