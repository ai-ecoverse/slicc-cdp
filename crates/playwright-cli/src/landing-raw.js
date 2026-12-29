({
  mouse(args, { up, deepest, owner, held, focusable }) {
    const tree = (node) => {
      const chain = [];
      for (let at = node; at; at = up(at)) if (at instanceof Element) chain.unshift(at);
      return chain;
    };
    const shared = (a, b) => {
      const chain = tree(a);
      for (let at = b; at; at = up(at)) if (chain.includes(at)) return at;
      return null;
    };
    const pointer = { pointerId: 1, pointerType: 'mouse', isPrimary: true };
    const base = { composed: true, view: window, ...held(args.modifiers) };
    const fire = (node, type, init, quiet) => {
      const kind = type.startsWith('pointer');
      const extra = kind ? pointer : {};
      const options = { ...base, bubbles: !quiet, cancelable: !quiet, ...extra, ...init };
      return node.dispatchEvent(new (kind ? PointerEvent : MouseEvent)(type, options));
    };
    const both = (node, suffix, init, quiet) => {
      fire(node, `pointer${suffix}`, { ...init, button: -1 }, quiet);
      fire(node, `mouse${suffix}`, { ...init, button: 0 }, quiet);
    };
    const cross = (from, to, init) => {
      const away = from?.isConnected ? tree(from) : [];
      const into = tree(to);
      if (away.length) both(from, 'out', init);
      for (const node of away.filter((at) => !into.includes(at)).reverse())
        both(node, 'leave', init, true);
      both(to, 'over', init);
      for (const node of into.filter((at) => !away.includes(at))) both(node, 'enter', init, true);
    };
    const clicks = [];
    let pressed = args.press ? deepest(...args.press) : null;
    const down = (target, init) => {
      fire(target, 'pointerdown', init);
      pressed = target;
      if (!fire(target, 'mousedown', { ...init, detail: 1 })) return;
      const next = target.closest(focusable);
      if (next && !next.disabled) next.focus({ preventScroll: true });
      else document.activeElement?.blur();
    };
    const release = (target, init) => {
      fire(target, 'pointerup', init);
      fire(target, 'mouseup', { ...init, detail: 1 });
      const common = pressed && shared(pressed, target);
      const type = init.button ? 'auxclick' : 'click';
      if (common) clicks.push(() => fire(common, type, { ...init, detail: 1 }));
      pressed = null;
    };
    const act = {
      move: (target, init) => both(target, 'move', init),
      down,
      up: release,
    };
    const hits = args.steps.map(([, x, y]) => deepest(x, y));
    const blocked = hits.findIndex((hit) => owner(hit));
    if (blocked >= 0) return `frame:${blocked}`;
    if (!hits.every(Boolean)) return 'missing';
    let last = args.from ? deepest(...args.from) : null;
    for (const [kind, x, y, buttons, button] of args.steps) {
      const target = deepest(x, y) ?? document.documentElement;
      const init = { clientX: x, clientY: y, buttons, button };
      if (target !== last) cross(last, target, init);
      last = target;
      act[kind](target, init);
    }
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      channel.port1.close();
      for (const click of clicks) click();
    };
    channel.port2.postMessage(0);
    return 'done';
  },
  unplain(args, target, send, button, reach) {
    const down = send('keydown');
    if (down) {
      if (args.command && reach.editable(target)) document.execCommand(args.command);
      else if (args.key === 'Tab') this.tab(args, target, reach);
      else if (args.key === 'Enter' && button) target.click();
    }
    if (args.phase === 'down') return;
    const up = send('keyup');
    if (down && up && args.key === ' ' && button) target.click();
  },
  tab(args, target, { owner, focusable }) {
    const stops = [...document.querySelectorAll(focusable)].filter(
      (node) => !owner(node) && !node.disabled && node.tabIndex >= 0 && node.getClientRects().length
    );
    const back = args.modifiers & 8;
    const at = stops.indexOf(target);
    const from = at < 0 && back ? 0 : at;
    stops[(from + (back ? -1 : 1) + stops.length) % stops.length]?.focus();
  },
  keys(args, target, { edit, editable, held, owner, focusable, untrusted }) {
    const activatable = 'a[href],area[href],button,input,select,summary,[role=button]';
    const erasers = { Backspace: 'delete', Delete: 'forwardDelete' };
    const enter = args.key === 'Enter';
    const typed = !!args.text && !enter && args.key !== 'Tab' && !(args.modifiers & 6);
    const button = !editable(target) && !!target.closest(activatable);
    const init = {
      key: args.key,
      code: args.code,
      bubbles: true,
      cancelable: true,
      composed: true,
      view: window,
      repeat: !!args.repeat,
      location: args.location ?? 0,
      ...held(args.modifiers),
    };
    const send = (type) => target.dispatchEvent(new KeyboardEvent(type, init));
    const fallback = () => {
      if (typed) return edit(target, 'insertText', args.text);
      if (!(target instanceof HTMLInputElement))
        return edit(target, target.isContentEditable ? 'insertParagraph' : 'insertLineBreak');
      target.form?.requestSubmit();
    };
    const down = () => {
      const erase = erasers[args.key];
      const go = send('keydown') && editable(target);
      if (go && erase) edit(target, erase);
      else if (go && !/^(Escape|Alt|Control|Meta|Shift)$/.test(args.key) && send('keypress'))
        fallback();
    };
    const space = args.key === ' ' && button;
    if (args.phase === 'up') {
      if (space && !untrusted) return 'unsupported';
      if (send('keyup') && space) target.click();
      return 'pressed';
    }
    const plain =
      typed || enter || /^(Backspace|Delete|Escape|Alt|Control|Meta|Shift)$/.test(args.key);
    if ((enter && button) || space || !plain) {
      if (!untrusted) return 'unsupported';
      this.unplain(args, target, send, button, { owner, focusable, editable });
      return 'pressed';
    }
    down();
    if (args.phase !== 'down') send('keyup');
    return 'pressed';
  },
});
