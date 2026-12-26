// The one world: nine pieces of crust with light below them, a star and nine rings inside, air and stars around.
import { GL, FULL, mul, dot, cross, add, scale, norm, len } from './gl.js';
const TAU = Math.PI*2, RAD = Math.PI/180, clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
export const ll = (lat, lon) => [Math.cos(lat*RAD)*Math.sin(lon*RAD), Math.sin(lat*RAD), Math.cos(lat*RAD)*Math.cos(lon*RAD)];
const T3 = m => [m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]];   // rows of a frame become the columns GL wants

const NOISE = `
float h31(vec3 p){ p = fract(p*.1031); p += dot(p, p.zyx + 31.32); return fract((p.x + p.y)*p.z); }
float vn(vec3 x){ vec3 i = floor(x), f = fract(x); f = f*f*(3. - 2.*f); return mix(mix(mix(h31(i), h31(i + vec3(1,0,0)), f.x), mix(h31(i + vec3(0,1,0)), h31(i + vec3(1,1,0)), f.x), f.y), mix(mix(h31(i + vec3(0,0,1)), h31(i + vec3(1,0,1)), f.x), mix(h31(i + vec3(0,1,1)), h31(i + vec3(1,1,1)), f.x), f.y), f.z); }`;

// a piece: g.x 0..1 from its centre to its edge, 1..2 down the broken side, 2..3 back along its underside; g.y once around
const CRUST_V = `
layout(location = 0) in vec2 g; uniform sampler2D tEdge; uniform sampler2DArray tH; uniform int uId; uniform mat3 uF; uniform vec3 uOff; uniform mat4 uVP; uniform float uExt, uDeep, uRise, uLod;
centroid out vec3 vS, vP; centroid out vec2 vQ; centroid out float vW, vD;
void main(){
  float r = g.x <= 2. ? min(g.x, 1.) : 3. - g.x, a = g.y*1024.; int i = int(a); float e = mix(texelFetch(tEdge, ivec2(i & 1023, uId), 0).r, texelFetch(tEdge, ivec2((i + 1) & 1023, uId), 0).r, fract(a)); vW = g.x - 1.; vD = (1. - r)*e;
  float R = r*e, t = g.y*${TAU}; vQ = R*vec2(cos(t), sin(t)); vS = vec3(sin(R)*vec2(cos(t), sin(t)), cos(R));
  float h = (textureLod(tH, vec3(vQ.x/uExt*.5 + .5, .5 - vQ.y/uExt*.5, uId), uLod).r*.0784 - .0314)*(1. - max(vW - 1., 0.)); vec3 p = vS*(1. + h*uRise)*(1. - clamp(vW, 0., 1.)*uDeep); vP = uF*p + uOff; gl_Position = uVP*vec4(vP, 1.);
}`;
const CRUST_F = `
centroid in vec3 vS, vP; centroid in vec2 vQ; centroid in float vW, vD; out vec4 o; uniform sampler2DArray tA, tN, tE, tH; uniform sampler2D uA, uN, uE; uniform float uTile, uTexT; uniform int uId, uMarch; uniform mat3 uF; uniform vec3 uEye, uSun, uSunC; uniform float uExt, uRise, uSeam, uHover, uTime, uNight, uHaze, uDeep, uCore, uLap[3]; ${NOISE}
vec3 sunAt(float mu){ return uSunC*mix(vec3(1., .20, .05), vec3(1., .80, .55), smoothstep(.0, .34, mu))*smoothstep(-.035, .10, mu); }
void main(){
  vec3 s = normalize(vS), N0 = uF*s, V = normalize(uEye - vP); float mu = dot(N0, uSun), day = smoothstep(-.05, .16, mu);
  if(vW > 0.001){                                     // the broken side: layers of rock, gold where it is close to the light inside; below, the star shines on it
    vec3 X = normalize(cross(dFdx(vP), dFdy(vP)) + 1e-9); float y = min(vW, 1.), lay = vn(vec3(y*34. + vn(s*21.)*2.4, s.xy*5.)), cr = vn(s*vec3(150., 150., 60.))*.6 + vn(s*330.)*.4, un = step(1.001, vW); vec3 rock = mix(vec3(.012, .008, .008), vec3(.085, .034, .020), lay*lay*lay)*(.25 + 1.5*cr*cr); vec3 L = rock*(sunAt(mu)*max(dot(X, uSun), 0.)*(1. - .45*uCore) + vec3(.02, .014, .03));
    float up = exp(-(1. - y)*3.4); L += vec3(1., .42, .07)*uSeam*(up*1.7 + .10)*(.45 + .9*cr*cr)*(1. - un); L += vec3(1., .72, .28)*uSeam*pow(max(0., 1. - y*14.), 2.)*.6*(1. - un);
vec3 P = -vP; float d2 = dot(P, P); if(dot(X, V) < 0.) X = -X; vec2 cw = s.xy*7. + .6*vec2(vn(s*9.), vn(s*9. + 5.)), ci = floor(cw); float f1 = 9., f2 = 9.; for(int j = -1; j < 2; j++) for(int i = -1; i < 2; i++){ vec2 c = ci + vec2(i, j), r = c + vec2(h31(vec3(c, 1.)), h31(vec3(c, 7.))) - cw; float q = dot(r, r); if(q < f1){ f2 = f1; f1 = q; } else f2 = min(f2, q); } float vein = (1. - smoothstep(.0, .045, sqrt(f2) - sqrt(f1)))*smoothstep(.30, .72, vn(s*3.3 + 3.)), bump = vn(s*34.)*.6 + vn(s*80.)*.4; vec3 U = vec3(.050, .040, .034)*(.25 + 1.5*bump*bump);
    L = mix(L, U*.05, un) + uCore*mix(rock*2.4, U*2.6, un)*vec3(.10, 1., .36)*pow(max(dot(X, normalize(P)), 0.), 1.5)*1.25/max(d2*d2, .5) + uCore*un*vec3(1., .40, .06)*vein*(.35 + bump)*.95; o = vec4(max(L, 0.), 1.); return; }
  vec2 u = vec2(vQ.x/uExt*.5 + .5, .5 - vQ.y/uExt*.5); vec3 q = vec3(u, uId); vec3 A = texture(tA, q).rgb, M = texture(tN, q).rgb, E = texture(tE, q).rgb;
  if(uTile > 0.){ vec2 w = vQ/uTexT*.5; vec2 c = abs(w); float k = uTile*(1. - smoothstep(.44, .5, max(c.x, c.y))); if(k > 0.){ vec2 t = vec2(w.x + .5, .5 - w.y); A = mix(A, texture(uA, t).rgb, k); M = mix(M, texture(uN, t).rgb, k); E = mix(E, texture(uE, t).rgb, k); } }
  A *= A; E = E*E*(.35 + .65*E)*7.; { float gr = smoothstep(.0, .25, min(E.g - E.r, E.g - E.b)/(E.g + .001)); E = mix(E, E*vec3(.32, 1., .62), gr); } vec2 n = (M.rg - .5019608)*2.; float gl = M.b, iz = 1./(1. + s.z);
  vec3 ex = vec3(1. - s.x*s.x*iz, -s.x*s.y*iz, -s.x), ey = vec3(-s.x*s.y*iz, 1. - s.y*s.y*iz, -s.y); vec3 N = uF*normalize(ex*n.x + ey*n.y + s*sqrt(max(.04, 1. - dot(n, n))));
  vec3 Sl = transpose(uF)*uSun; float sh = 1.;           // long shadows: along the height map towards the sun
  if(uMarch > 0 && mu > -.06 && mu < .75){ vec2 d = vec2(dot(Sl, ex), dot(Sl, ey)); float dl = length(d), tn = max(mu, .004)/dl; d /= dl; float h0 = texture(tH, q).r*.0784, st = .0045; for(int i = 1; i <= uMarch; i++){ float t = st*(float(i) + .5*h31(vec3(gl_FragCoord.xy, 1.)) - .25); vec2 p = vQ + d*t; float h = textureLod(tH, vec3(p.x/uExt*.5 + .5, .5 - p.y/uExt*.5, uId), 0.).r*.0784; sh = min(sh, 1. - smoothstep(.0, .35, (h - h0 - t*tn - .0006)/(t*.55 + .0010)*1.0)); st *= 1.32; } }
  vec3 S = sunAt(mu)*sh; float nl = max(dot(N, uSun), 0.); vec3 H = normalize(V + uSun), Nw = N; float gli = 1.;
  if((uId == 3 || uId == 8) && gl > .4){ float far = smoothstep(.35, 1.1, length(fwidth(vQ))*330.); vec3 w = vec3(vn(vec3(vQ*330., uTime*.9)), vn(vec3(vQ.yx*250., 7. - uTime*.7)), vn(vec3(vQ*150., uTime*.5))) - .5; Nw = normalize(N + w*.26*(1. - .8*far)*smoothstep(.4, .8, gl)); gli = mix(mix(.10, 4.2, smoothstep(.56, .80, vn(vec3(vQ*430., uTime*1.4 + 3.)))), .38, far); }      // the sea has small waves: the sun breaks into sparks
  float ro = mix(.62, .10, gl), a2 = ro*ro*ro*ro, nh = max(dot(Nw, H), 0.), dd = nh*nh*(a2 - 1.) + 1., nv = max(dot(N0, V), .04), F = .04 + .96*pow(1. - max(dot(H, V), 0.), 5.); vec3 F0 = mix(F*vec3(1., .44, .05), min(A*2.2, 1.), gl*step(.09, A.r)*.7);
  vec3 L = A*(S*nl*1.05 + vec3(.050, .036, .085)*(.35 + .65*day)*.55 + vec3(.012, .022, .026)); L += S*nl*F0*min(a2/(3.1416*dd*dd)*.25/max(nv, .2), mix(2.6, 5., gl*step(.09, A.r)))*gli;
  float life = .86 + .28*vn(vec3(vQ*85., uTime*.8));       // the lights live: water runs to its mouth, bytes blink, light races along the three tracks
  if(uId == 7) life = .55 + 1.0*vn(vec3(vQ*58. - vec2(.35, -.94)*uTime*.9, 3.)); else if(uId == 6) life = .62 + .76*vn(vec3(floor(vQ*52.), uTime*1.3));
  else if(uId == 1){ vec2 a = vec2(.9135, .4067); float along = dot(vQ, a), v = dot(vQ, vec2(-a.y, a.x)) - .012*sin(along*3.1 + 1.); for(int i = 0; i < 3; i++){ float d = abs(v - (i == 0 ? .135 : i == 1 ? 0. : -.135)), h = fract(uLap[i]*1.4 + float(i)*.31 - along*.55 + .5); if(d < .02) E += (i == 0 ? vec3(1., .16, .10) : i == 1 ? vec3(1., .52, .10) : vec3(.05, 1., .34))*exp(-d*d/3e-6)*(pow(h, 9.)*3.5 + pow(h, 90.)*16.); } }
  L += E*life*mix(uNight, .16, day*(1. - .35*(1. - sh))); float rim = exp(-max(vD, 0.)/.0085); L += vec3(1., .46, .09)*uSeam*rim*(.10 + .55*rim)*(.6 + .4*vn(s*60.)); L += (vec3(1., .58, .16)*.42*exp(-max(vD, 0.)/.05) + A*.55 + E*.35)*uHover;
  float v = 1. - nv, hz = v*v*v*(.35 + .65*v*v)*uHaze; vec3 air = mix(vec3(.006, .10, .062), mix(vec3(.95, .085, .020), vec3(1.05, .40, .085), smoothstep(-.02, .42, mu)), smoothstep(-.20, .10, mu)); L = mix(L, air*(.12 + .88*smoothstep(-.18, .2, mu)), clamp(hz*.80, 0., .86)); o = vec4(max(L, 0.), 1.);
}`;
const BALL_V = `layout(location = 0) in vec2 g; uniform mat4 uVP; uniform float uR; out vec3 vS; void main(){ float a = g.x*${Math.PI}, b = g.y*${TAU}; vS = vec3(sin(a)*cos(b), cos(a), sin(a)*sin(b)); gl_Position = uVP*vec4(vS*uR, 1.); }`;
const MELT_F = `in vec3 vS; out vec4 o; uniform float uTime, uSeam, uStar; uniform vec3 uEye; ${NOISE} void main(){ vec3 s = normalize(vS); vec3 w = vec3(vn(s*5. + uTime*.03), vn(s*5. + 9.), vn(s*5. - uTime*.025)); float a = vn(s*9. + w*3.), b = vn(s*31. + w*6. + uTime*.08), f = a*.65 + b*.35; vec3 c = mix(vec3(.50, .040, .004), vec3(1.7, .52, .06), smoothstep(.25, .62, f)); c = mix(c, vec3(3.2, 1.9, .62), smoothstep(.60, .84, f)); c = mix(c, mix(vec3(.01, .7, .18), vec3(1.0, 5., 1.7), smoothstep(.35, .80, f)), uStar); o = vec4(c*uSeam*(.75 + .25*sin(uTime*.7 + a*9.)), 1.); }`;
// the air around the world, seen against the dark
const AIR_F = `in vec2 uv; out vec4 o; uniform vec3 uEye, uX, uY, uZ, uSun; uniform vec2 uShift; uniform float uAir, uFlare, uSee; void main(){ vec2 q = uv*2. - 1. - uShift; vec3 d = normalize(uZ + q.x*uX + q.y*uY); float b = -dot(uEye, d); vec3 p = uEye + d*max(b, 0.); float r = length(p), h = max(r - 1., 0.); vec3 t = p/r; float m = dot(t, uSun), fw = max(dot(d, uSun), 0.);
  vec3 L = vec3(0.); if(b > 0.){ float lit = smoothstep(-.42, .30, m), g = exp(-h/.030), k = exp(-h/.0085); L += mix(vec3(1.2, .085, .020), vec3(1.5, .58, .15), smoothstep(-.20, .45, m))*lit*(g*.34 + k*.75)*(.55 + 2.2*pow(fw, 5.)); L += vec3(.020, .42, .26)*(g*.10 + k*.22)*(1. - .75*lit); L += vec3(.55, .10, .30)*exp(-h/.060)*lit*.05; }
  float see = b > 0. ? smoothstep(.985, 1.03, r) : 1.; float c = acos(clamp(dot(d, uSun), -1., 1.)); L += uFlare*(see*(vec3(34., 22., 10.)*smoothstep(.0085, .0060, c) + vec3(7., 3.2, .75)*exp(-c*95.)) + (.35 + .65*uSee)*(vec3(.80, .25, .030)*exp(-c*21.) + vec3(.13, .014, .006)*exp(-c*6.5)) + uSee*vec3(1., .42, .09)*exp(-abs(dot(d, uY)/dot(d, uZ) - dot(uSun, uY)/dot(uSun, uZ))/dot(uY, uY)*95.)*exp(-c*8.)*.8); o = vec4(L*uAir, 1.); }`;
const STAR_V = `layout(location = 0) in vec4 p; uniform mat4 uVP; uniform vec3 uEye; uniform float uPx; out vec3 c; void main(){ gl_Position = uVP*vec4(uEye + p.xyz*50., 1.); gl_Position.z = gl_Position.w*.9999; float m = p.w; gl_PointSize = clamp(uPx*(1.1 + 2.2*m*m), 1., 9.); float k = fract(m*91.7); c = (k < .5 ? mix(vec3(1., .78, .52), vec3(1., .92, .82), k*2.) : mix(vec3(1., .92, .82), vec3(.62, .74, 1.), k*2. - 1.))*(.10 + 1.5*m*m*m*m); }`;
const STAR_F = `in vec3 c; out vec4 o; uniform float uStars; void main(){ vec2 q = gl_PointCoord*2. - 1.; o = vec4(c*exp(-dot(q, q)*3.2)*uStars, 1.); }`;
// finishing: bright parts spread, then a film curve that keeps colours full
const DOWN_F = `in vec2 uv; out vec4 o; uniform sampler2D t; uniform vec2 px; uniform float cut; void main(){ vec3 c = texture(t, uv + px*vec2(-1, -1)).rgb + texture(t, uv + px*vec2(1, -1)).rgb + texture(t, uv + px*vec2(-1, 1)).rgb + texture(t, uv + px).rgb; c *= .25; float m = max(c.r, max(c.g, c.b)); c *= cut > 0. ? smoothstep(cut*.35, cut*2.2, m) : 1.; o = vec4(min(c, 24.), 1.); }`;
const UP_F = `in vec2 uv; out vec4 o; uniform sampler2D t, b; uniform vec2 px; uniform float k; void main(){ vec3 c = texture(t, uv).rgb*4.; c += (texture(t, uv + px*vec2(1, 0)).rgb + texture(t, uv - px*vec2(1, 0)).rgb + texture(t, uv + px*vec2(0, 1)).rgb + texture(t, uv - px*vec2(0, 1)).rgb)*2.; c += texture(t, uv + px).rgb + texture(t, uv - px).rgb + texture(t, uv + px*vec2(1, -1)).rgb + texture(t, uv + px*vec2(-1, 1)).rgb; o = vec4(c/16.*k + texture(b, uv).rgb, 1.); }`;
const FIN_F = `in vec2 uv; out vec4 o; uniform sampler2D t, b; uniform float uExp, uBloom, uSeed, uFade; float h21(vec2 p){ vec3 q = fract(vec3(p.xyx)*.1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y)*q.z); }
void main(){ vec3 c = texture(t, uv).rgb + texture(b, uv).rgb*uBloom; vec2 q = uv - .5; c *= uExp*(1. - .55*dot(q, q)); float l = dot(c, vec3(.25, .65, .10)); c = max(mix(vec3(l), c, 1.14), 0.); vec3 x = c*(2.51*c + .02)/(c*(2.43*c + .62) + .13); float m = max(c.r, max(c.g, c.b)) + 1e-5, y = m*(2.51*m + .02)/(m*(2.43*m + .62) + .13); x = mix(x, c/m*y, .55); x = pow(clamp(x, 0., 1.), vec3(1./2.2)); x += (h21(gl_FragCoord.xy + uSeed) - .5)*(.012 + .018*(1. - x)*x*4.); o = vec4(x*uFade + vec3(.0196, .0118, .0157)*(1. - uFade), 1.); }`;

// the star in the middle and the nine rings around it
const SUN_F = `in vec3 vS; out vec4 o; uniform float uTime, uCore; uniform vec3 uEye; ${NOISE} void main(){ vec3 s = normalize(vS); float t = uTime*.16, v = max(dot(normalize(uEye - s*.15), s), 0.); vec3 w = vec3(vn(s*3. + t), vn(s*3. + 7. - t), vn(s*3. + 13. + t*.7)); float a = vn(s*6. + w*2.6 + t), b = vn(s*17. + w*5. - t*2.), c = vn(s*47. + w*9.); float f = a*.55 + b*.30 + c*.15; vec3 L = mix(vec3(.001, .10, .025), vec3(.03, 1.5, .40), smoothstep(.28, .62, f)); L = mix(L, vec3(1.3, 6.5, 2.3), smoothstep(.54, .82, f)); o = vec4((L*(.6 + 1.*v) + vec3(.05, 1.4, .42)*pow(1. - v, 2.2))*uCore, 1.); }`;
const HALO_F = `in vec2 uv; out vec4 o; uniform vec3 uEye, uX, uY, uZ; uniform vec2 uShift; uniform float uCore, uTime; ${NOISE} void main(){ vec2 q = uv*2. - 1. - uShift; vec3 d = normalize(uZ + q.x*uX + q.y*uY); float b = -dot(uEye, d); vec3 p = uEye + d*max(b, 0.); float r = length(p); vec3 n = p/max(r, 1e-4); float ray = .65 + .7*vn(n*5. + uTime*.05)*vn(n*13. - uTime*.03); vec3 L = b > 0. ? vec3(.03, 1., .32)*(.030/(r*r*9. + .030)*ray + .010/(r*r*2.2 + .10)*ray) : vec3(0.); o = vec4(L*uCore*.60, 1.); }`;
const RACE_V = `layout(location = 0) in vec2 g; uniform mat4 uVP; uniform mat3 uT; uniform vec3 uEye, uX, uY; uniform vec4 uB; out vec2 vT; void main(){
  if(uB.w == 0.){ vT = g*2. - 1.; gl_Position = uVP*vec4(uT*(vec3(cos(uB.z), 0., sin(uB.z))*uB.x) + (uX*vT.x + uY*vT.y)*uB.y, 1.); return; }            // the head: a round glow that faces the reader
  float t = uB.z - g.y*uB.w, w = uB.y*(uB.w > 6. ? 1. : smoothstep(0., .035, g.y)*mix(1., .30, g.y)); vec3 d = vec3(cos(t), 0., sin(t)), p = uT*(d*uB.x), T = uT*vec3(-sin(t), 0., cos(t)), s = normalize(cross(T, uEye - p)); vT = vec2(g.x*2. - 1., g.y); gl_Position = uVP*vec4(p + s*(g.x*2. - 1.)*w, 1.); }`;
const RACE_F = `in vec2 vT; out vec4 o; uniform vec3 uC; uniform vec4 uB; uniform float uOn; ${NOISE} void main(){
  if(uB.w == 0.){ float q = dot(vT, vT); o = vec4((vec3(5.2, 4.6, 3.6)*exp(-q*520.) + uC*(exp(-q*90.)*1.7 + exp(-sqrt(q)*6.5)*.34*max(1. - q, 0.)))*uOn, 1.); return; }
  float a = max(1. - abs(vT.x), 0.), f = max(1. - vT.y, 0.); if(uB.w > 6.){ o = vec4(uC*.30*smoothstep(0., .5, a)*uOn, 1.); return; }
  float th = vn(vec3(vT.x*11., vT.y*5., uB.x*31.)); th = .25 + 2.6*th*th*th;          // threads that thin out and cool behind the head
  o = vec4((mix(uC, vec3(3.6, 3., 2.2), f*f*f*f*f*f*f*f*f*f)*a*(f*f*f*th*1.15 + a*a*a*f*f*f*f*f*f*1.5))*uOn, 1.); }`;
const RING_V = `layout(location = 0) in vec2 g; uniform mat4 uVP; uniform mat3 uT; uniform vec4 uB; out vec3 vP, vN; out vec2 vT; void main(){ int k = int(g.x*7. + .5), f = k/2; float c = float(k & 1), t = g.y*${TAU}; vec2 e = f == 0 ? vec2(1., c*2. - 1.) : f == 1 ? vec2(1. - 2.*c, 1.) : f == 2 ? vec2(-1., 1. - 2.*c) : vec2(c*2. - 1., -1.); vec2 n = f == 0 ? vec2(1, 0) : f == 1 ? vec2(0, 1) : f == 2 ? vec2(-1, 0) : vec2(0, -1);
  float r = uB.x + e.x*uB.y, y = e.y*uB.z; vec3 d = vec3(cos(t), 0., sin(t)); vP = uT*(d*r + vec3(0., y, 0.)); vN = uT*(d*n.x + vec3(0., n.y, 0.)); vT = vec2(f == 2 ? 1. - g.y : g.y, (f & 1) == 0 ? .5 - e.y*.5 : 2. + e.x); gl_Position = uVP*vec4(vP, 1.); }`;
const RING_F = `in vec3 vP, vN; in vec2 vT; out vec4 o; uniform vec3 uEye, uSun; uniform sampler2D tText; uniform vec4 uB; uniform float uOn, uCore, uRow, uTime; ${NOISE}
vec3 around(vec3 r, vec3 p){ float s = max(dot(r, p), 0.), h = r.y; vec3 c = vec3(.010, .007, .008) + vec3(3.4, 1.62, .40)*smoothstep(.085, .0, abs(h - .30 - .16*sin(atan(r.z, r.x)*2.))) + vec3(1.7, .70, .14)*smoothstep(.05, .0, abs(h + .12 - .10*sin(atan(r.z, r.x)*3. + 1.))) + vec3(.9, .36, .07)*smoothstep(.62, 1., h)*.6 + vec3(1.1, .55, .16)*pow(max(dot(r, uSun), 0.), 26.)*3.2 + vec3(.24, .07, .02)*smoothstep(-.2, -.9, h)*.35; return c + vec3(.03, .95, .30)*(pow(s, 4.)*.20 + pow(s, 24.)*1.9)*uCore; }
void main(){ vec3 N = normalize(vN), V = normalize(uEye - vP), P = -vP; if(dot(N, V) < 0.) N = -N; float d = length(P); P /= d; float side = step(1.5, vT.y), y = clamp(vT.y, .0, 1.), tx = side > .5 ? 0. : texture(tText, vec2(1. - vT.x, (uRow + clamp(vT.y, .02, .98))/9.)).r; float br = vn(vec3(vT.x*2400., vT.y*3., uRow*7.)), pa = vn(vP*11.)*.6 + vn(vP*37.)*.4; vec3 T = normalize(cross(N, vP)); N = normalize(N + T*(br - .5)*.10 + (pa - .5)*.05);
  vec3 R = reflect(-V, N), F0 = mix(vec3(.62, .30, .070), vec3(1., .60, .18), pa); float fr = pow(1. - max(dot(N, V), 0.), 5.); vec3 L = (F0 + (1. - F0)*fr)*around(R, P)*(.40 + .85*br*br + .15*pa); L += F0*.05*(vec3(.05, 1., .33)*max(dot(N, P), 0.)*uCore/(d*d + .15) + vec3(2.4, 1.5, .7)*max(dot(N, uSun), 0.));
  float e = side > .5 ? 0. : 1. - smoothstep(.0, .045, min(y, 1. - y)); L += F0*e*(.05 + .30*around(R, P)); L = mix(L, L*.10, tx); L += mix(vec3(1., .46, .10)*.62, vec3(.06, 1., .34)*3.4, uOn)*tx*(.25 + .75*uCore); L += vec3(.03, 1., .30)*uOn*(1. - side)*(.035 + .22*e); o = vec4(max(L, 0.), 1.); }`;

const grid = (n, m, extra) => {                          // n steps outwards, m around; extra: values of g.x behind the last step
  const X = [...Array(n + 1)].map((_, i) => i/n).concat(extra), a = new Float32Array(X.length*(m + 1)*2), I = new Uint32Array((X.length - 1)*m*6); let k = 0;
  for (const x of X) for (let j = 0; j <= m; j++) { a[k++] = x; a[k++] = j/m; } k = 0;
  for (let i = 0; i < X.length - 1; i++) for (let j = 0; j < m; j++) { const p = i*(m + 1) + j, q = p + m + 1; I[k++] = p; I[k++] = q; I[k++] = p + 1; I[k++] = p + 1; I[k++] = q; I[k++] = q + 1; } return [a, I];
};

const wall = [1.002, 1.06, 1.2, 1.45, 1.72, 2, 2.002, 2.12, 2.3, 2.5, 2.75, 3];

export class World {
  constructor(canvas, layout, { small = false } = {}) {
    this.canvas = canvas; const G = this.G = new GL(canvas), g = G.g; this.small = small; this.L = layout; this.scale = 1; this.time = 0; this.lift = new Float32Array(9); this.hover = -1; this.tiles = new Map();
    this.F = layout.frames; this.ext = layout.ext; const E = new Float32Array(1024*9); this.edge = layout.edge.map(r => r.map(x => x/1e4)); this.edge.forEach((e, i) => E.set(e, i*1024));
    this.tEdge = G.tex(g.TEXTURE_2D, () => { g.texImage2D(g.TEXTURE_2D, 0, g.R32F, 1024, 9, 0, g.RED, g.FLOAT, E); }, { min: g.NEAREST, mag: g.NEAREST });
    this.P = { crust: G.program('crust', CRUST_V, CRUST_F), melt: G.program('melt', BALL_V, MELT_F), air: G.program('air', FULL, AIR_F), star: G.program('star', STAR_V, STAR_F), down: G.program('down', FULL, DOWN_F), up: G.program('up', FULL, UP_F), fin: G.program('fin', FULL, FIN_F), sun: G.program('sun', BALL_V, SUN_F), halo: G.program('halo', FULL, HALO_F), ring: G.program('ring', RING_V, RING_F), race: G.program('race', RACE_V, RACE_F) };
    this.band = G.mesh(...grid(7, small ? 180 : 360, []), 2); this.trail = G.mesh(...grid(2, 256, []), 2); this.lap = [0, 0, 0]; this.fine = G.mesh(...grid(small ? 120 : 220, small ? 512 : 1024, wall), 2); this.mid = G.mesh(...grid(small ? 56 : 84, small ? 256 : 512, wall), 2); this.ball = G.mesh(...grid(48, 96, []), 2);
    const r = (() => { let s = 7; return () => (s = (s*16807) % 2147483647)/2147483647; })(), st = new Float32Array((small ? 900 : 2200)*4); for (let i = 0; i < st.length; i += 4) { const z = r()*2 - 1, a = r()*TAU, q = Math.sqrt(1 - z*z); st.set([q*Math.cos(a), z, q*Math.sin(a), r()**1.6], i); } const ix = new Uint32Array(st.length/4).map((_, i) => i); this.stars = G.mesh(st, ix, 4);
  }
  // pictures: base = the nine pieces in one file each for colour, slopes and own light, laid out 3 x 3; WebP for browsers that cannot read AVIF
  async load(url) {
    const g = this.G.g, get = async u => createImageBitmap(await (await fetch(u)).blob(), { colorSpaceConversion: 'none', premultiplyAlpha: 'none' });
    const array = (b, f = g.RGBA8) => { const s = b.width/3, lv = Math.log2(s) + 1 | 0, t = this.G.tex(g.TEXTURE_2D_ARRAY, () => g.texStorage3D(g.TEXTURE_2D_ARRAY, lv, f, s, s, 9), { min: g.LINEAR_MIPMAP_LINEAR, aniso: 4 }); const c = document.createElement('canvas'), x = c.getContext('2d', { alpha: false }); c.width = c.height = s; for (let i = 0; i < 9; i++) { x.drawImage(b, -(i % 3)*s, -(i/3 | 0)*s); g.bindTexture(g.TEXTURE_2D_ARRAY, t.t); g.texSubImage3D(g.TEXTURE_2D_ARRAY, 0, 0, 0, i, s, s, 1, g.RGBA, g.UNSIGNED_BYTE, c); } g.generateMipmap(g.TEXTURE_2D_ARRAY); b.close(); return t; };
    const [a, n, e, h] = await Promise.all(['a', 'n', 'e', 'h'].map(k => get(url(k, 'avif')).catch(() => get(url(k, 'webp')))));
    this.tA = array(a); this.tN = array(n); this.tE = array(e); this.tH = array(h); this.ready = true;
  }
  async tile(i, url) {                                   // the sharp picture of one piece
    if (this.tiles.has(i)) return; const o = { on: 0 }; this.tiles.set(i, o); const g = this.G.g;
    const m = await Promise.all(['a', 'n', 'e'].map(async k => createImageBitmap(await (await fetch(url(i, k))).blob(), { colorSpaceConversion: 'none', premultiplyAlpha: 'none' }))).catch(() => null); if (!m) { this.tiles.delete(i); return; }
    for (let j = 0; j < 3; j++) { o['ane'[j]] = this.G.tex(g.TEXTURE_2D, () => { g.texImage2D(g.TEXTURE_2D, 0, g.RGBA8, g.RGBA, g.UNSIGNED_BYTE, m[j]); g.generateMipmap(g.TEXTURE_2D); }, { min: g.LINEAR_MIPMAP_LINEAR, aniso: 8 }); m[j].close(); await new Promise(r => setTimeout(r, 30)); }
    o.ok = true; if (this.tiles.size > 3) { const far = [...this.tiles.entries()].filter(([k, t]) => t.ok && k !== i).sort((p, q) => p[1].on - q[1].on)[0]; if (far) { for (const k of 'ane') g.deleteTexture(far[1][k].t); this.tiles.delete(far[0]); } }
  }
  size(w, h) {                                           // w, h: pixels of the screen; scale: how many of them we can afford
    const W = Math.max(2, Math.round(w*this.scale)), H = Math.max(2, Math.round(h*this.scale)); if (this.W === W && this.H === H) return; const c = this.canvas; c.width = this.W = W; c.height = this.H = H; [this.ms, this.hdr, ...(this.chain || [])].forEach(t => t && t.drop());
    this.ms = this.G.target(W, H, { samples: this.lite ? 0 : this.small ? 2 : 4, depth: true }); this.hdr = this.G.target(W, H); this.chain = []; for (let i = 1, a = W, b = H; i <= 6; i++) { a = Math.max(2, a >> 1); b = Math.max(2, b >> 1); this.chain.push(this.G.target(a, b)); if (i === 1) this.half = this.chain[0]; }
  }
  // the camera looks at a place on the ground from alt above it, leaning by pitch; sx, sy: where in the picture that place is (-1..1)
  view(p) {
    const n = ll(p.lat, p.lon), e0 = norm(cross([0, 1, 0], n)), u0 = cross(n, e0), b = (p.brg || 0)*RAD, e = add(scale(e0, Math.cos(b)), u0, Math.sin(b)), u = add(scale(u0, Math.cos(b)), e0, -Math.sin(b)), a = (p.pitch || 0)*RAD;
    const back = add(scale(n, Math.cos(a)), u, -Math.sin(a)), eye = add(n, back, p.alt), z = scale(back, -1), y = cross(e, z), f = 1/Math.tan((p.fov || 30)*RAD/2), as = this.W/this.H, N = Math.max(.02, p.alt*.12), R = p.alt + 6;
    const V = [e[0], y[0], -z[0], 0, e[1], y[1], -z[1], 0, e[2], y[2], -z[2], 0, -dot(e, eye), -dot(y, eye), dot(z, eye), 1], P = [f/as, 0, 0, 0, 0, f, 0, 0, -(p.sx || 0), -(p.sy || 0), (R + N)/(N - R), -1, 0, 0, 2*R*N/(N - R), 0];
    const az = (p.az ?? 60)*RAD, el = (p.el ?? 18)*RAD, sun = norm(add(add(scale(e, Math.cos(el)*Math.sin(az)), u, Math.cos(el)*Math.cos(az)), n, Math.sin(el))); return { eye, VP: mul(P, V), X: scale(e, as/f), Y: scale(y, 1/f), Z: z, sun, f, as, p };
  }
  project(v, d) { const m = v.VP, w = m[3]*d[0] + m[7]*d[1] + m[11]*d[2] + m[15]; return [((m[0]*d[0] + m[4]*d[1] + m[8]*d[2] + m[12])/w*.5 + .5), .5 - (m[1]*d[0] + m[5]*d[1] + m[9]*d[2] + m[13])/w*.5, dot(norm(add(v.eye, d, -1)), norm(d))]; }
  engrave(font, words) {                                 // the names of the stages, cut into the rings; drawn once with the page's own letters
    const g = this.G.g, W = 4096, H = 64, c = document.createElement('canvas'), x = c.getContext('2d'); c.width = W; c.height = H*9; x.fillStyle = '#000'; x.fillRect(0, 0, W, H*9); x.fillStyle = x.strokeStyle = '#fff'; x.textBaseline = 'middle';
    words.forEach(([a, b], i) => { const y = i*H; for (let k = 0; k < 360; k++) { const X = k/360*W, l = k % 10 ? k % 5 ? 5 : 8 : 13; x.fillRect(X, y + 5, 1.5, l); x.fillRect(X, y + H - 5 - l, 1.5, l); } const n = 3; for (let k = 0; k < n; k++) { let X = (k + .08)*W/n; x.font = `500 27px ${font}`; x.letterSpacing = '9px'; x.fillText(a, X, y + H/2 + 1); X += x.measureText(a).width + 26; x.font = `400 19px ${font}`; x.letterSpacing = '2px'; x.fillText(b, X, y + H/2 + 1); } });
    this.tText = this.G.tex(g.TEXTURE_2D, () => { g.texImage2D(g.TEXTURE_2D, 0, g.RGBA8, g.RGBA, g.UNSIGNED_BYTE, c); g.generateMipmap(g.TEXTURE_2D); }, { min: g.LINEAR_MIPMAP_LINEAR, aniso: 8 });
  }
  inside(p, v, core) {                                    // star, light around it, rings; p.rings 0..9: how many have found their place, p.on: which one is lit
    const G = this.G, g = G.g, P = this.P, t = this.time; G.use(P.sun, { uVP: v.VP, uR: .150, uTime: t, uCore: core, uEye: v.eye }); this.ball.draw(); if (!this.tText) return; const N0 = scale(v.Z, -1), U0 = norm(v.Y), E0 = norm(v.X), Yr = norm(add(scale(U0, .86), N0, .50)), Zr = cross(E0, Yr);
    for (let i = 0; i < 9; i++) { const k = clamp((p.rings ?? 9) - i), e = 1 - (1 - k)**3, a = (1 - e)*(1.3 + i*.37) + .34*Math.sin(i*2.4 + .4), b = (1 - e)*(2.2 - i*.5) + .42*Math.cos(i*2.4 + .4) + .25, w = t*(.05 + .008*i)*(i % 2 ? -1 : 1) + i*1.3; if (k <= 0 && p.rings !== undefined) continue;
      const c1 = Math.cos(w), s1 = Math.sin(w), c2 = Math.cos(a), s2 = Math.sin(a), c3 = Math.cos(b), s3 = Math.sin(b), X = [c1, 0, -s1], Y = [0, 1, 0], Z = [s1, 0, c1], T = [X, Y, Z].map(([x, y, z]) => { const y1 = y*c2 - z*s2, z1 = y*s2 + z*c2; const p1 = [x*c3 + z1*s3, y1, -x*s3 + z1*c3]; return add(add(scale(E0, p1[0]), Yr, p1[1]), Zr, p1[2]); }).flat();
      G.use(P.ring, { uVP: v.VP, uT: T, uB: [.225 + i*.055 + (1 - e)*1.2, .0065, .0225, 0], uEye: v.eye, uSun: v.sun, tText: this.tText, uOn: p.on === undefined ? 0 : clamp(1 - Math.abs(p.on - i)), uCore: core, uRow: i, uTime: t }); this.band.draw(); }
    g.enable(g.BLEND); g.disable(g.DEPTH_TEST); G.use(P.halo, { uEye: v.eye, uX: v.X, uY: v.Y, uZ: v.Z, uShift: [p.sx || 0, p.sy || 0], uCore: core, uTime: t }); G.full(); g.disable(g.BLEND); g.enable(g.DEPTH_TEST);
  }
  dense(n, m) { this.fine = this.mid = this.G.mesh(...grid(n, m, wall), 2); }   // for the still pictures
  spot(i, k = 1) { return scale(this.F[i][2], k); }
  pick(v, x, y) {                                        // x, y in 0..1 of the picture: which piece is there, or -1
    const q = [(x*2 - 1) - (v.p.sx || 0), (1 - y*2) - (v.p.sy || 0)], d = norm(add(add(v.Z, v.X, q[0]), v.Y, q[1])), b = dot(v.eye, d), h = b*b - dot(v.eye, v.eye) + 1; if (h < 0) return -1; const s = add(v.eye, d, -b - Math.sqrt(h));
    for (let i = 0; i < 9; i++) { const [e, u, n] = this.F[i], z = dot(s, n), r = Math.acos(clamp(z, -1, 1)), a = Math.atan2(dot(s, u), dot(s, e))/TAU; if (r < this.edge[i][Math.floor((a + 1)*1024) % 1024] + .006) return i; } return -1;
  }
  draw(p, dt) {
    const G = this.G, g = G.g, P = this.P; if (!this.ready || !this.W) return; this.time += dt; const v = this.v = this.view(p), boom = p.boom || 0, seam = (p.seam ?? 1);
    for (let i = 0; i < 3; i++) this.lap[i] = (this.lap[i] + dt*(this.race?.[i] || 0)*TAU/14) % (TAU*1000);
    G.into(this.ms); g.clearColor(.0009, .0004, .0008, 1); g.clear(g.COLOR_BUFFER_BIT | g.DEPTH_BUFFER_BIT); g.enable(g.BLEND); g.blendFunc(g.ONE, g.ONE); g.disable(g.DEPTH_TEST); g.disable(g.CULL_FACE);
    if (p.stars !== 0) { G.use(P.star, { uVP: v.VP, uEye: v.eye, uPx: this.H/820, uStars: p.stars ?? 1 }); g.bindVertexArray(this.stars.vao); g.drawElements(g.POINTS, this.stars.n, g.UNSIGNED_INT, 0); }
    G.use(P.air, { uEye: v.eye, uX: v.X, uY: v.Y, uZ: v.Z, uSun: v.sun, uShift: [p.sx || 0, p.sy || 0], uAir: (p.air ?? 1)*(1 - clamp(boom*4)), uFlare: p.flare ?? 0, uSee: p.flare ? clamp((Math.acos(clamp(-dot(v.sun, norm(v.eye)), -1, 1)) - Math.asin(1/len(v.eye)))*60 + .7) : 0 }); G.full(); g.disable(g.BLEND); g.enable(g.DEPTH_TEST); g.depthFunc(g.LEQUAL);
    const core = clamp(boom*3); if (core > 0) this.inside(p, v, core*(p.core ?? 1));
    if (boom < .62) { const k = clamp((.62 - boom)/.5), e = k*k*(3 - 2*k); G.use(P.melt, { uVP: v.VP, uStar: 1 - clamp(e*3.2 - .06), uR: .13 + (.952 - boom*.32 - .13)*e,      /* the melt grows out of the star */ uTime: this.time, uSeam: seam*1.15, uEye: v.eye }); this.ball.draw(); }
    const near = p.alt < 2.2; this.order = this.order || [...Array(9).keys()];
    for (const i of this.order) {
      const f = this.F[i], c = f[2], face = dot(norm(add(v.eye, c, -.4)), c); if (!boom && dot(v.eye, c) < .62 - .78*len(v.eye)*.0 && Math.acos(clamp(dot(norm(v.eye), c), -1, 1)) > Math.acos(1/len(v.eye)) + .92) continue;
      const t = this.tiles.get(i), want = t && t.ok ? 1 : 0; if (t && t.ok) { t.on = Math.min(1, t.on + dt*1.6); } const li = this.lift[i], off = scale(c, li*.030 + boom*(p.push?.[i] ?? 1.15)); const big = t && t.ok && near;
      G.use(P.crust, { uVP: v.VP, uId: i, uF: T3(f), uOff: off, uExt: this.ext[i], uDeep: .052 + .10*boom, uRise: p.rise ?? 1, uLod: big ? 0 : near ? 1 : 1.6, tEdge: this.tEdge, tH: this.tH, tA: this.tA, tN: this.tN, tE: this.tE, uTile: want ? t.on : 0, uTexT: t?.half ?? this.L.tile, uA: want ? t.a : this.tEdge, uN: want ? t.n : this.tEdge, uE: want ? t.e : this.tEdge, uMarch: this.lite ? 0 : this.small ? 5 : 8, uEye: v.eye, uSun: v.sun, uSunC: [3.1, 3.1, 3.1].map(x => x*(p.sun ?? 1)), uSeam: seam*(1 + li*.8)*(1 - core*.75), uCore: core, uLap: this.lap.map(x => x/TAU), uHover: li*(p.glow ?? .5), uTime: this.time, uNight: p.night ?? .85, uHaze: (p.haze ?? 1)*(1 - clamp(boom*3)) }); (big && !this.lite ? this.fine : this.mid).draw();
    }
    if (p.race > .01) { g.enable(g.BLEND); g.depthMask(false); [[1.36, .30, .10, [2.6, .22, .18]], [1.26, -.16, .62, [2.6, 1.15, .16]], [1.16, .10, -.42, [.10, 2.6, .95]]].forEach(([r, a, b, c], i) => {
      const s = this.race?.[i] || 0; const ca = Math.cos(a), sa = Math.sin(a), cb = Math.cos(b), sb = Math.sin(b), T = [cb, sb*ca, sb*sa, -sb, cb*ca, cb*sa, 0, -sa, ca], u = { uVP: v.VP, uT: T, uEye: v.eye, uC: c, uOn: p.race, uX: norm(v.X), uY: norm(v.Y) }, at = -this.lap[i] + 1.2 + i*.5; G.use(P.race, { ...u, uB: [r, .0022, 0, TAU] }); this.trail.draw(); G.use(P.race, { ...u, uB: [r, .020, at, -(.40 + Math.min(2.6, s*.24))] }); this.trail.draw(); G.use(P.race, { ...u, uB: [r, .30, at, 0] }); this.trail.draw(); }); g.depthMask(true); g.disable(g.BLEND); }
    this.finish(p);
  }
  finish(p) {
    const G = this.G, g = G.g, P = this.P, C = this.chain; g.disable(g.DEPTH_TEST); g.bindFramebuffer(g.READ_FRAMEBUFFER, this.ms.fb); g.bindFramebuffer(g.DRAW_FRAMEBUFFER, this.hdr.fb); g.blitFramebuffer(0, 0, this.W, this.H, 0, 0, this.W, this.H, g.COLOR_BUFFER_BIT, g.NEAREST); g.invalidateFramebuffer(g.READ_FRAMEBUFFER, [g.COLOR_ATTACHMENT0, g.DEPTH_ATTACHMENT]);
    let src = this.hdr; C.forEach((c, i) => { G.into(c); G.use(P.down, { t: src.tex, px: [.5/c.w, .5/c.h], cut: i ? 0 : .42 }); G.full(); src = c; });
    if (!this.ups) this.ups = []; for (let i = C.length - 2; i >= 0; i--) { let u = this.ups[i]; if (!u || u.w !== C[i].w || u.h !== C[i].h) { u?.drop(); u = this.ups[i] = G.target(C[i].w, C[i].h); } G.into(u); G.use(P.up, { t: src.tex, b: C[i].tex, px: [1/src.w, 1/src.h], k: .82 }); G.full(); src = u; }
    G.into(null); G.use(P.fin, { t: this.hdr.tex, b: src.tex, uExp: p.exp ?? 1, uBloom: (p.bloom ?? 1)*.085, uSeed: (this.time*61) % 97, uFade: p.fade ?? 1 }); G.full();
  }
}
