import { createContext, runInContext } from 'node:vm';

export function mousePage(vendor = 'Google Inc.') {
  const events = [];
  const listeners = new Map();
  const tasks = [];
  const cancelled = new Set();
  const activated = [];
  class Event {
    constructor(type, init) {
      Object.assign(this, { isTrusted: false }, init, { type });
    }
  }
  class Element {
    constructor(id, parentNode = null) {
      Object.assign(this, { id, parentNode, isConnected: true, tabIndex: 0 });
    }
    dispatchEvent(event) {
      event.target = this;
      events.push(event);
      for (const listener of listeners.get(event.type) ?? []) listener(event);
      return !cancelled.has(event.type);
    }
    closest() {
      return this.activates ? this : null;
    }
    blur() {}
    focus() {
      document.activeElement = this;
    }
    click() {
      activated.push(this);
    }
    getClientRects() {
      return [{}];
    }
  }
  class ShadowRoot {}
  class Owner extends Element {}
  class Field extends Element {}
  class Channel {
    constructor() {
      this.port1 = { close() {} };
      this.port2 = { postMessage: () => tasks.push(() => this.port1.onmessage()) };
    }
  }
  const pad = new Element('pad');
  const src = new Element('src', pad);
  const dst = new Element('dst', pad);
  const field = new Field('field', pad);
  Object.assign(field, { type: 'text', value: 'typed' });
  const commands = [];
  const document = {
    execCommand: (command, _ui, text) => {
      commands.push([command, document.activeElement.id, ...(text === undefined ? [] : [text])]);
      return true;
    },
    activeElement: pad,
    body: pad,
    documentElement: pad,
    visibilityState: 'hidden',
    elementFromPoint: (x) => (x < 200 ? src : dst),
    querySelectorAll: () => [src, dst],
  };
  const context = createContext({
    document,
    navigator: { vendor },
    window: {},
    Element,
    ShadowRoot,
    HTMLIFrameElement: Owner,
    HTMLFrameElement: Owner,
    HTMLObjectElement: Owner,
    HTMLEmbedElement: Owner,
    HTMLInputElement: Field,
    HTMLTextAreaElement: Field,
    MouseEvent: Event,
    PointerEvent: Event,
    KeyboardEvent: Event,
    MessageChannel: Channel,
    addEventListener: (type, listener) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(listener);
    },
    removeEventListener: (type, listener) => listeners.get(type)?.delete(listener),
  });
  const evaluate = (expression, filename) => {
    const value = runInContext(expression, context, { filename });
    while (tasks.length) tasks.shift()();
    return value;
  };
  const send = (type, params, target = document.elementFromPoint(params.x, params.y)) => {
    target.dispatchEvent(new Event(type, { ...params, isTrusted: true }));
  };
  return { events, evaluate, send, pad, src, dst, field, document, commands, cancelled, activated };
}
