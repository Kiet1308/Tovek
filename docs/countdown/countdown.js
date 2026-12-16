(() => {
  'use strict';
  const $ = selector => document.querySelector(selector);
  const target = Date.parse($('time').dateTime);
  const canonical = $('link[rel=canonical]').href;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const timer = $('.timer');
  const numbers = [...document.querySelectorAll('.number')];
  const ignite = $('#ignite');
  const calendar = $('#calendar');
  const soundButton = $('#sound');
  const fs = $('#fullscreen');
  const share = $('#share');
  let scene, sound, previous, timeout, noticeTimeout;

  // Fixed advances and a shared baseline keep the dial still as the digits roll.
  const glyphs = [
    'M36 5C15 5 6 13 6 34V70C6 91 15 99 36 99S66 91 66 70V34C66 13 57 5 36 5Z',
    'M10 25L39 6H44V103',
    'M6 32Q6 5 36 5T66 29C66 62 7 55 7 95V98H71',
    'M6 6H64V10L34 47H39C57 47 66 55 66 72S56 99 36 99S6 91 6 73',
    'M55 103V6H50L5 69V73H72',
    'M66 6H11L8 50C14 45 24 42 36 42C57 42 66 50 66 70S56 99 36 99S6 91 6 75',
    'M65 27C65 13 55 5 37 5C16 5 6 16 6 39V69C6 89 16 99 36 99S66 90 66 70S56 42 37 42S6 52 6 68',
    'M1 6H66V11L24 102',
    'M36 49C55 49 64 42 64 27S54 5 36 5S8 12 8 27S17 49 36 49ZM36 49C16 49 5 57 5 74S16 99 36 99S67 91 67 74S56 49 36 49Z',
    'M7 77C7 91 17 99 35 99C56 99 66 88 66 65V35C66 15 56 5 36 5S6 14 6 34S16 62 35 62S66 52 66 36',
  ];
  const svg = 'http://www.w3.org/2000/svg';
  function setNumber(pair, value, animate) {
    while (pair.childElementCount > value.length) pair.lastChild.remove();
    for (let i = 0; i < value.length; i++) {
      let digit = pair.children[i];
      if (!digit) {
        digit = document.createElementNS(svg, 'svg');
        digit.setAttribute('viewBox', '0 0 72 104');
        digit.setAttribute('class', 'digit');
        digit.append(document.createElementNS(svg, 'path'));
        pair.append(digit);
      }
      if (digit.dataset.value === value[i]) continue;
      digit.dataset.value = value[i];
      digit.firstChild.setAttribute('d', glyphs[value[i]]);
      if (animate) {
        digit.animate([
          { transform: 'translateY(10%)', opacity: .45 },
          { transform: 'translateY(0)', opacity: 1 },
        ], { duration: 230, easing: 'cubic-bezier(.17,.82,.3,1)' });
      }
    }
  }

  function tick() {
    clearTimeout(timeout);
    const ms = target - Date.now();
    const seconds = Math.max(0, Math.ceil(ms / 1000));
    if (previous !== seconds) {
      timer.hidden = !seconds;
      calendar.hidden = !seconds;
      $('.launched').hidden = !!seconds;
      if (seconds === 0) {
        setCalendar(false);
        document.title = 'Tovek V3 Beta';
        if (previous > 0) scene?.ignite();
      } else {
        const values = [Math.floor(seconds / 86400), Math.floor(seconds / 3600) % 24,
          Math.floor(seconds / 60) % 60, seconds % 60];
        const animate = !reduced.matches && previous === seconds + 1;
        timer.style.setProperty('--extra', Math.max(0, String(values[0]).length - 2));
        values.forEach((n, i) => setNumber(numbers[i], String(n).padStart(2, '0'), animate));
        $('#remaining').textContent = values.map((n, i) =>
          n + ' ' + ['day', 'hour', 'minute', 'second'][i] + (n === 1 ? '' : 's')).join(', ');
        if (previous === seconds + 1) sound?.tick(seconds);
      }
      previous = seconds;
      if (reduced.matches) scene?.schedule();
    }
    // Schedule at the next boundary, never accumulate interval or background-tab drift.
    if (ms > 0 && !document.hidden) timeout = setTimeout(tick, ms - (seconds - 1) * 1000 + 2);
  }

  function message(text) {
    clearTimeout(noticeTimeout);
    $('#notice').textContent = text;
    noticeTimeout = setTimeout(() => { $('#notice').textContent = ''; }, 2300);
  }

  function setCalendar(open) {
    $('#options').hidden = !open;
    calendar.setAttribute('aria-expanded', String(open));
  }
  const utc = new Date(target).toISOString().replace(/[-:]/g, '').replace('.000', '');
  $('#google').href = 'https://calendar.google.com/calendar/render?' + new URLSearchParams({
    action: 'TEMPLATE', text: 'Tovek V3 Beta release', dates: utc + '/' + utc,
    details: canonical, location: 'https://github.com/Kiet1308/Tovek/releases',
  });
  calendar.addEventListener('click', () => setCalendar($('#options').hidden));
  document.addEventListener('click', event => {
    if (!calendar.contains(event.target)) setCalendar(false);
  });
  document.addEventListener('focusin', event => {
    if (!event.target.closest('.calendar')) setCalendar(false);
  });
  document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !$('#options').hidden) {
      setCalendar(false);
      calendar.focus();
    }
  });

  share.hidden = false;
  share.addEventListener('click', async () => {
    if (navigator.share && matchMedia('(pointer: coarse)').matches) {
      try {
        await navigator.share({ title: 'Tovek V3 Beta', url: canonical });
        return;
      } catch (error) {
        if (error.name === 'AbortError') return;
      }
    }
    try {
      await navigator.clipboard.writeText(canonical);
      message('Link copied');
    } catch {
      window.prompt('Copy the countdown link', canonical);
    }
  });

  fs.hidden = !document.fullscreenEnabled;
  fs.addEventListener('click', async () => {
    try {
      if (document.fullscreenElement) await document.exitFullscreen();
      else await document.documentElement.requestFullscreen();
    } catch { message('Fullscreen unavailable'); }
  });
  document.addEventListener('fullscreenchange', () => {
    fs.setAttribute('aria-label', document.fullscreenElement ? 'Exit fullscreen' : 'Enter fullscreen');
  });

  // The countdown, calendar and release link work independently of both renderers.
  tick();
  window.addEventListener('pageshow', tick);
  document.addEventListener('visibilitychange', tick);

  if (window.AudioContext && window.createSound) {
    soundButton.hidden = false;
    soundButton.addEventListener('click', async () => {
      try {
        sound ??= createSound();
        const playing = await sound.toggle();
        soundButton.setAttribute('aria-pressed', String(playing));
        $('#sound-state').textContent = playing ? 'on' : 'off';
      } catch { message('Audio unavailable'); }
    });
  }

  if (!window.createEclipse) return;
  scene = createEclipse({
    target, reduced,
    onCharge: () => sound?.charge(),
    onCancel: () => sound?.cancel(),
    onIgnite: () => sound?.burst(),
  });
  ignite.hidden = false;
  ignite.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) return;
    ignite.setPointerCapture(event.pointerId);
    scene.hold();
  });
  ignite.addEventListener('lostpointercapture', scene.release);
  ignite.addEventListener('contextmenu', e => e.preventDefault());
  ignite.addEventListener('keydown', event => {
    if (event.code === 'Space' || event.key === 'Enter') {
      event.preventDefault();
      if (!event.repeat) scene.hold();
    }
  });
  ignite.addEventListener('keyup', event => {
    if (event.code === 'Space' || event.key === 'Enter') scene.release();
  });
  ignite.addEventListener('blur', scene.release);
  window.addEventListener('blur', scene.release);
  // A synthesized click, e.g. from a screen reader, has no press duration.
  ignite.addEventListener('click', event => { if (!event.detail) scene.ignite(); });
})();
