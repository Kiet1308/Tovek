'use strict';

function createEclipse({ target, reduced, onCharge, onCancel, onIgnite }) {
  const canvas = document.querySelector('#embers');
  const ctx = canvas.getContext('2d');
  const sky = document.querySelector('#sky');
  const display = document.querySelector('.display');
  const ring = document.querySelector('.charge');
  const caption = document.querySelector('#ignite span');
  const portrait = matchMedia('(max-aspect-ratio: 5/8)');
  const tau = 2 * Math.PI;
  const clamp = n => Math.max(0, Math.min(n, 1));
  const ease = x => x * x * (3 - 2 * x);
  const ramp = (x, a, b) => ease(clamp((x - a) / (b - a)));
  let w, h, sun, plasma, frame, last = 0, lastLight = 0;
  let holdStart = null, burstStart = null, charge = 0;
  let pointerX = 0, pointerY = 0, driftX = 0, driftY = 0;
  const mote = document.createElement('canvas');
  mote.width = mote.height = 64;
  const brush = mote.getContext('2d');
  const glow = brush.createRadialGradient(32, 32, 0, 32, 32, 32);
  glow.addColorStop(0, '#fffcde');
  glow.addColorStop(.09, '#ffc269');
  glow.addColorStop(.2, '#ff6420bb');
  glow.addColorStop(.5, '#ff3b0d35');
  glow.addColorStop(1, '#ff390000');
  brush.fillStyle = glow;
  brush.fillRect(0, 0, 64, 64);

  function resize() {
    w = canvas.clientWidth;
    h = canvas.clientHeight;
    if (!w || !h) return;
    const scale = Math.min(2, devicePixelRatio, Math.sqrt(3800000 / (w * h)));
    canvas.width = Math.round(w * scale);
    canvas.height = Math.round(h * scale);
    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    // Measured in each original sky, before its responsive horizontal crop.
    const [cx, cy, radius, width, height] = portrait.matches
      ? [451, 854, 566, 910, 1728]
      : [827, 625, 533, 1672, 941];
    const sx = sky.offsetWidth / width, sy = h / height;
    sun = { x: w / 2 + (cx - width / 2) * sx, y: cy * sy, rx: radius * sx, ry: radius * sy };
    if (!reduced.matches && !plasma && window.createPlasma) {
      plasma = createPlasma(document.querySelector('#plasma'));
    }
    document.querySelector('#plasma').style.display = reduced.matches ? 'none' : '';
    plasma?.resize(w, h, sun);
    schedule();
  }

  // One sweep across the inner limb per minute. The last sixty seconds
  // illuminate the whole scale, reaching the right marker at release.
  function dial(now, light) {
    const { x, y, rx, ry } = sun;
    const radius = portrait.matches ? .845 : .88;
    const span = Math.min(.74, Math.asin(Math.min(.95, .44 * w / (rx * radius))));
    const left = Math.max(0, (target - now) / 1000);
    const hand = left === 0 ? 1 : (60 - left % 60) % 60 / 60;
    const size = Math.max(3, Math.min(h * .0065, w * .009));
    ctx.save();
    ctx.translate(x, y);
    ctx.scale(rx / ry, 1);
    const r = ry * radius;
    ctx.strokeStyle = 'rgba(255,191,144,.21)';
    ctx.lineWidth = .8;
    ctx.beginPath();
    ctx.arc(0, 0, r, -Math.PI / 2 - span, -Math.PI / 2 + span);
    ctx.stroke();
    for (let i = 0; i <= 120; i++) {
      const angle = (i / 60 - 1) * span;
      const major = i % 10 === 0;
      const illuminated = i / 120 <= hand;
      const length = size * (major ? 1.75 : i % 2 ? .48 : .95);
      ctx.strokeStyle = illuminated ? '#ff914c' : '#ffe5d5';
      ctx.globalAlpha = (major ? .8 : i % 2 ? .26 : .47) * (illuminated ? 1 : .62);
      ctx.beginPath();
      ctx.moveTo(Math.sin(angle) * (r - 3), -Math.cos(angle) * (r - 3));
      ctx.lineTo(Math.sin(angle) * (r - 3 - length), -Math.cos(angle) * (r - 3 - length));
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
    ctx.strokeStyle = '#ff7c3a';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(0, 0, r, -Math.PI / 2 - span, -Math.PI / 2 + span * (2 * hand - 1));
    ctx.stroke();
    ctx.rotate(span * (2 * hand - 1));
    ctx.translate(0, -r);
    const flare = size * (5 + light);
    ctx.drawImage(mote, -flare / 2, -flare / 2, flare, flare);
    ctx.rotate(Math.PI / 4);
    ctx.fillStyle = '#fffce4';
    ctx.fillRect(-2, -2, 4, 4);
    ctx.restore();
  }

  // A rising field of ash. Nearby particles move faster across the lens.
  const ash = Array.from({ length: 320 }, () => ({
    x: Math.random(), t: Math.random(), z: Math.random() ** 2,
    speed: .5 + Math.random(), phase: Math.random() * tau,
  }));
  function atmosphere(t) {
    const n = Math.min(ash.length, Math.round(75 + w * h / 5900));
    for (let i = 0; i < n; i++) {
      const a = ash[i];
      const depth = .28 + a.z;
      const life = (a.t + t * .046 * a.speed * depth) % 1;
      const x = ((a.x + life * .17 + Math.sin(t * .38 + a.phase) * .017 + 1) % 1) * w + driftX * depth * 13;
      const y = h * (.99 - .92 * life) + Math.sin(t * .44 + i) * depth * 9 + driftY * depth * 8;
      const edge = Math.hypot((x - sun.x) / sun.rx, (y - sun.y) / sun.ry);
      const visible = Math.max(ramp(edge, .86, 1.1), ramp(y / h, .55, .79));
      const flicker = .78 + .22 * Math.sin(t * 2.4 + i * 3);
      const size = (2 + 11 * a.z) * (1.3 - life) * flicker;
      ctx.globalAlpha = Math.sin(life * Math.PI) * (.08 + .85 * visible);
      ctx.drawImage(mote, x - size / 2, y - size / 2, size, size);
    }
    ctx.globalAlpha = 1;
  }

  // V3 is an extruded point cloud. Sample the faces and the edges separately
  // so the silhouette stays legible as the particles turn in perspective.
  const contours = [
    [[-1.31,-.5],[-.99,-.5],[-.71,.22],[-.23,-.5],[.12,-.5],[-.58,.5],[-.91,.5]],
    [[.23,-.5],[1.1,-.5],[1.28,-.34],[1.24,-.1],[1.1,0],[1.2,.1],[1.16,.34],
     [.96,.5],[-.22,.5],[-.06,.27],[.81,.27],[.88,.22],[.89,.14],[.85,.1],
     [.18,.1],[.21,-.1],[.89,-.1],[.95,-.14],[.96,-.22],[.91,-.27],[.07,-.27]],
  ];
  let cloud;
  function makeCloud() {
    const face = new Path2D();
    const points = [];
    function add(x, y, edge) {
      const side = Math.random() < (edge ? .5 : .14);
      points.push({ x, y, z: side ? .18 * Math.random() : .006 * Math.random(),
        phase: Math.random() * tau, distance: Math.random(), edge, side });
    }
    for (const outline of contours) {
      face.moveTo(...outline[0]);
      outline.forEach(([x, y], i) => {
        const [u, v] = outline[(i + 1) % outline.length];
        face.lineTo(u, v);
        const count = Math.ceil(Math.hypot(u - x, v - y) * 180);
        for (let j = 0; j < count; j++) add(x + (u - x) * j / count, y + (v - y) * j / count, true);
      });
      face.closePath();
    }
    while (points.length < 10500) {
      const x = Math.random() * 2.62 - 1.31, y = Math.random() - .5;
      if (brush.isPointInPath(face, x, y)) add(x, y, false);
    }
    return points;
  }

  // The particles cool into a faceted, reflective surface. Both layers use
  // the same camera and contours, even when tilted by a pointer.
  function metal(focus, sin, cos, tilt, age) {
    function project([x, y], z) {
      const depth = z * cos - x * sin;
      const scale = focus * 4 / (4 + depth);
      return [(x * cos + z * sin) * scale, (y + tilt * depth) * scale];
    }
    function polygon(vertices, fill, outline) {
      ctx.beginPath();
      for (const point of vertices) ctx.lineTo(...point);
      ctx.closePath();
      ctx.fillStyle = fill;
      ctx.fill();
      ctx.strokeStyle = outline;
      ctx.stroke();
    }
    const sheen = ctx.createLinearGradient(-focus * .18, -focus * .5, focus * .15, focus * .5);
    sheen.addColorStop(0, '#ffa563');
    sheen.addColorStop(.24, '#6e2913');
    sheen.addColorStop(.49, '#2d0b05');
    sheen.addColorStop(.535, '#a7340d');
    sheen.addColorStop(.8, '#491408');
    sheen.addColorStop(1, '#ff7927');
    const edge = ctx.createLinearGradient(0, -focus * .45, 0, focus * .47);
    edge.addColorStop(0, '#fff1cd');
    edge.addColorStop(.38, '#ff723a');
    edge.addColorStop(.68, '#ffa669');
    edge.addColorStop(1, '#fff1cd');
    ctx.globalAlpha = ramp(age, .52, .99) * (1 - ramp(age, 2.16, 2.55));
    ctx.lineJoin = 'round';
    ctx.lineWidth = Math.max(.9, focus * .005);
    for (const outline of contours) {
      const front = outline.map(v => project(v, 0));
      const back = outline.map(v => project(v, .18));
      for (let i = 0; i < front.length; i++) {
        const j = (i + 1) % front.length;
        const lit = front[i][0] < front[j][0];
        polygon([front[i], front[j], back[j], back[i]], lit ? '#d24b15' : '#360d04', '#ff642a');
      }
      polygon(front, sheen, edge);
    }
  }

  function formation(power, age) {
    cloud ??= makeCloud();
    const joining = age < 0;
    const focus = Math.min(.225 * h, .30 * w);
    const rotation = -.54 + .32 * age + driftX * .23;
    const tilt = driftY * .15 - .17;
    const sin = Math.sin(rotation), cos = Math.cos(rotation);
    const dissolve = ramp(age, 2.3, 3.65);
    const pull = 1 - ease(power);
    const size = Math.max(2, focus * .017);
    ctx.translate(w * .5, h * .424);
    if (age > .52 && age < 2.55) metal(focus, sin, cos, tilt, age);
    ctx.globalCompositeOperation = 'lighter';
    for (const p of cloud) {
      let x, y, alpha;
      if (joining) {
        if (p.distance > power * .35) continue;
        const d = (p.distance * 9 + 1) * pull + .08;
        const spin = p.phase + power * 4 + 2 * d;
        x = Math.cos(spin) * d;
        y = Math.sin(spin) * d * .62;
        alpha = .8 * power;
      } else {
        const progress = clamp(age / (.42 + p.distance * .48));
        const form = ease(progress);
        const scatter = (1 - form) * (.08 + progress * 2.5 * p.distance) + dissolve * (1.2 + p.distance * 2.2);
        const a = p.phase + (1 - form) * 4.16 + dissolve * 1.7;
        const px = p.x * form + scatter * Math.cos(a);
        const py = p.y * form + scatter * Math.sin(a);
        const z = p.z * cos - px * sin;
        const perspective = 4 / (4 + z);
        x = (px * cos + p.z * sin) * perspective;
        y = (py + tilt * z) * perspective;
        const sweep = Math.max(0, 1 - 2.5 * Math.abs(px + py * .35 + 3.1 - age * 2));
        const flicker = .34 + .22 * Math.sin(p.phase + age * 3);
        alpha = clamp((p.side ? .23 : p.edge ? .82 : flicker) + sweep + .45 * (1 - form)) * (1 - dissolve);
      }
      const diameter = size * (p.edge ? 1.45 : 1.15 + p.distance);
      ctx.globalAlpha = alpha;
      ctx.drawImage(mote, x * focus - diameter / 2, y * focus - diameter / 2, diameter, diameter);
    }
  }

  function schedule() {
    if (!frame && !document.hidden) frame = requestAnimationFrame(render);
  }
  function render(now) {
    frame = 0;
    const dt = Math.min(.1, (now - last) / 1000);
    const moving = !reduced.matches;
    const active = holdStart !== null || burstStart !== null || charge > 0;
    if (!active && moving && dt < .03) return schedule();
    last = now;
    if (holdStart !== null) {
      charge = clamp((now - holdStart) / 1500);
      if (charge === 1) ignite();
    } else if (charge) {
      charge = Math.max(0, charge - dt * 2.8);
    }

    let age = burstStart === null ? -1 : Math.max(0, (now - burstStart) / 1000);
    if (age > (moving ? 3.65 : 2.5)) {
      burstStart = null;
      caption.textContent = 'Hold to ignite';
      age = -1;
    }
    const fade = age >= 0 ? (moving ? 1 - ramp(age, 2.7, 3.6) : 1)
      : moving ? ramp(charge, .24, .9) : 0;
    display.style.opacity = 1 - fade;
    ring.style.strokeDashoffset = 1 - (age >= 0 ? fade : charge);
    const t = moving ? now / 1000 : 0;
    const clock = Date.now();
    // During the final ten seconds the corona pulses on each second boundary.
    const left = (target - clock) / 1000;
    const pulse = left > 0 && left <= 10 ? (1 - left / 12) * (.45 + .55 * Math.cos(tau * left)) : 0;
    driftX += (pointerX - driftX) * dt * 3;
    driftY += (pointerY - driftY) * dt * 3;
    ctx.clearRect(0, 0, w, h);
    if (moving && (now - lastLight >= 33 || active)) {
      lastLight = now;
      plasma?.draw(t, Math.max(charge, .65 * pulse), age);
    }
    atmosphere(t);
    dial(clock, Math.sin(t * 3));
    if (age >= 0 || (moving && charge > 0)) {
      ctx.save();
      formation(charge, moving ? age : 1.5);
      ctx.restore();
    }
    if (moving || holdStart !== null || charge) schedule();
  }
  function hold() {
    if (holdStart !== null || burstStart !== null) return;
    holdStart = performance.now();
    caption.textContent = 'Charging';
    onCharge();
    schedule();
  }
  function release() {
    if (holdStart === null) return;
    holdStart = null;
    caption.textContent = 'Hold to ignite';
    onCancel();
  }
  function ignite() {
    if (burstStart !== null) return;
    holdStart = null;
    charge = 0;
    burstStart = performance.now();
    caption.textContent = 'Tovek V3';
    // Also wake the scene if reduced motion is switched on during a burst.
    setTimeout(schedule, 2550);
    onIgnite();
    schedule();
  }

  document.addEventListener('pointermove', event => {
    if (!reduced.matches) {
      pointerX = event.clientX / w * 2 - 1;
      pointerY = event.clientY / h * 2 - 1;
    }
  }, { passive: true });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      release();
      cancelAnimationFrame(frame);
      frame = 0;
    } else schedule();
  });
  reduced.addEventListener('change', resize);
  new ResizeObserver(resize).observe(canvas);
  resize();
  return { hold, release, ignite, schedule };
}
