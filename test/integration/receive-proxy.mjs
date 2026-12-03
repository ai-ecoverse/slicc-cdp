import net from 'node:net';

export const MESSAGE_LIMIT = 12 * 1024 * 1024;
export const OLD_MESSAGES_LIMIT = 150000;
export const OLD_BYTES_LIMIT = 128 * 1024 * 1024;

export function limitsFor(mib) {
  return {
    bytes: mib * 1024 * 1024,
    messages: Math.max(1, Math.floor((OLD_MESSAGES_LIMIT * mib) / 128)),
  };
}

export function frameHeader(length, opcode = 1) {
  if (length < 126) return Buffer.from([0x80 | opcode, length]);
  if (length < 65536) {
    const head = Buffer.from([0x80 | opcode, 126, 0, 0]);
    head.writeUInt16BE(length, 2);
    return head;
  }
  const head = Buffer.alloc(10);
  head[0] = 0x80 | opcode;
  head[1] = 127;
  head.writeBigUInt64BE(BigInt(length), 2);
  return head;
}

export function textFrame(text) {
  const payload = Buffer.from(text);
  return Buffer.concat([frameHeader(payload.length), payload]);
}

export const OVERSIZED = frameHeader(MESSAGE_LIMIT + 1);

function splitter(onFrame) {
  let head = null;
  const chunks = [];
  let size = 0;
  let need = 2;
  return (chunk) => {
    if (head !== false) {
      head = head ? Buffer.concat([head, chunk]) : chunk;
      const end = head.indexOf('\r\n\r\n');
      if (end < 0) return;
      onFrame({ http: head.subarray(0, end + 4) });
      chunk = head.subarray(end + 4);
      head = false;
    }
    chunks.push(chunk);
    size += chunk.length;
    if (size < need) return;
    const pending = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, size);
    chunks.length = 0;
    let offset = 0;
    for (;;) {
      const available = pending.length - offset;
      need = 2;
      if (available < 2) break;
      const second = pending[offset + 1];
      let length = second & 0x7f;
      let header = 2;
      if (length === 126) {
        need = 4;
        if (available < 4) break;
        length = pending.readUInt16BE(offset + 2);
        header = 4;
      } else if (length === 127) {
        need = 10;
        if (available < 10) break;
        length = Number(pending.readBigUInt64BE(offset + 2));
        header = 10;
      }
      const mask = second & 0x80 ? 4 : 0;
      const total = header + mask + length;
      need = total;
      if (available < total) break;
      const bytes = pending.subarray(offset, offset + total);
      onFrame({
        bytes,
        length,
        fin: (pending[offset] & 0x80) !== 0,
        opcode: pending[offset] & 0x0f,
        payload: () => {
          const payload = Buffer.from(bytes.subarray(header + mask));
          if (mask) {
            const key = bytes.subarray(header, header + 4);
            for (let i = 0; i < payload.length; i += 1) payload[i] ^= key[i & 3];
          }
          return payload;
        },
      });
      offset += total;
    }
    const rest = pending.subarray(offset);
    size = rest.length;
    if (size) chunks.push(Buffer.from(rest));
  };
}

function parse(frame) {
  if (frame.opcode !== 1 || !frame.fin) return undefined;
  try {
    return JSON.parse(frame.payload().toString('utf8'));
  } catch {
    return undefined;
  }
}

export async function receiveProxy(upstreamUrl) {
  const upstream = new URL(upstreamUrl);
  const connections = [];
  const rules = [];
  const filters = [];
  const watchers = [];
  const waiting = [];
  const cancels = new Set();
  let shut = false;
  const wake = () => {
    for (const resume of waiting.splice(0)) resume();
  };
  const settled = (executor) => {
    let cancel;
    const promise = new Promise((resolve, reject) => {
      cancel = () => reject(new Error('the receive proxy closed before this settled'));
      executor((value) => {
        cancels.delete(cancel);
        resolve(value);
      });
    });
    cancels.add(cancel);
    promise.catch(() => {});
    return promise;
  };
  const waitFor = async (check) => {
    for (;;) {
      if (shut) throw new Error('the receive proxy closed before this settled');
      const found = check();
      if (found) return found;
      await new Promise((resolve) => waiting.push(resolve));
    }
  };
  const until = (check) => {
    const promise = waitFor(check);
    promise.catch(() => {});
    return promise;
  };
  const server = net.createServer((holder) => {
    const index = connections.length;
    const browser = net.connect(Number(upstream.port), upstream.hostname);
    const pending = new Map();
    const connection = {
      index,
      holder,
      browser,
      toHolder: { frames: 0, bytes: 0, messages: 0 },
      fromHolder: { frames: 0, bytes: 0, messages: 0, after: 0 },
      commands: [],
      timeline: [],
      injected: null,
      frozen: false,
      holderEnded: false,
      holderClosed: false,
      closed: false,
      held: [],
      withheld: [],
      withheldLog: [],
    };
    connections.push(connection);
    const toBrowser = (bytes) => {
      if (!browser.destroyed) browser.write(bytes);
    };
    const toHolder = (bytes) => {
      if (holder.destroyed || connection.frozen) return;
      connection.toHolder.bytes += bytes.length;
      holder.write(bytes);
    };
    holder.on(
      'data',
      splitter((frame) => {
        if (frame.http) return toBrowser(frame.http);
        if (connection.injected) connection.fromHolder.after += frame.bytes.length;
        connection.fromHolder.frames += 1;
        connection.fromHolder.bytes += frame.bytes.length;
        const message = parse(frame);
        if (message) {
          connection.fromHolder.messages += 1;
          connection.commands.push(message);
          if (message.id !== undefined) {
            const { id, method, sessionId } = message;
            const entry = {
              id,
              method,
              sessionId: sessionId ?? null,
              at: Date.now(),
              reply: null,
              err: false,
              message,
            };
            connection.timeline.push(entry);
            pending.set(id, entry);
          }
        }
        const rule = message && rules.find((item) => item.when(message, connection));
        if (rule) {
          rules.splice(rules.indexOf(rule), 1);
          rule.act({ connection, message, bytes: frame.bytes });
          wake();
          return;
        }
        toBrowser(frame.bytes);
      })
    );
    browser.on(
      'data',
      splitter((frame) => {
        if (frame.http) {
          if (!holder.destroyed) holder.write(frame.http);
          return;
        }
        const message =
          pending.size || filters.length || watchers.length ? parse(frame) : undefined;
        const entry = pending.get(message?.id);
        if (entry) {
          entry.reply = Date.now();
          entry.err = Object.hasOwn(message, 'error');
          pending.delete(message.id);
        }
        if (connection.frozen) return;
        if (!connection.injected && frame.length > MESSAGE_LIMIT)
          connection.injected = { at: Date.now(), bytes: frame.bytes.length, forwarded: true };
        if (message && filters.some((filter) => filter(message, connection))) {
          connection.withheld.push(message);
          const targetId = message.params?.targetId ?? message.params?.targetInfo?.targetId;
          connection.withheldLog.push({
            method: message.method,
            sessionId: message.sessionId ?? null,
            ...(typeof targetId === 'string' && { targetId }),
            at: Date.now(),
          });
          wake();
          return;
        }
        connection.toHolder.frames += 1;
        if ((frame.opcode === 1 || frame.opcode === 0) && frame.fin)
          connection.toHolder.messages += 1;
        for (const watcher of watchers.splice(0))
          if (!message || !watcher.when(message)) watchers.push(watcher);
          else watcher.found(message);
        toHolder(frame.bytes);
      })
    );
    holder.on('end', () => {
      connection.holderEnded = true;
      wake();
    });
    holder.on('close', () => {
      connection.holderClosed = true;
      wake();
    });
    const end = () => {
      connection.closed = true;
      holder.destroy();
      browser.destroy();
      wake();
    };
    for (const socket of [holder, browser]) {
      socket.on('close', end);
      socket.on('error', end);
    }
    wake();
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const inject = (connection, bytes = OVERSIZED) => {
    connection.injected = { at: Date.now(), bytes: bytes.length };
    connection.toHolder.bytes += bytes.length;
    if (!connection.holder.destroyed) connection.holder.write(bytes);
    connection.frozen = true;
    wake();
  };
  return {
    url: `ws://127.0.0.1:${server.address().port}${upstream.pathname}`,
    port: server.address().port,
    connections,
    until,
    inject,
    async holderClosed(connection, ms = 30000) {
      let timer;
      const expired = new Promise((_, reject) => {
        timer = setTimeout(
          () => reject(new Error(`the holder socket did not close within ${ms} ms`)),
          ms
        );
      });
      try {
        await Promise.race([until(() => connection.holderClosed), expired]);
      } finally {
        clearTimeout(timer);
      }
    },
    injectOn(when, bytes = OVERSIZED, { outstanding = false } = {}) {
      const open = outstanding
        ? connections
            .filter((connection) => !connection.frozen && !connection.closed)
            .flatMap((connection) =>
              connection.timeline
                .filter((entry) => entry.reply === null && when(entry.message, connection))
                .map((entry) => ({ connection, message: entry.message, at: entry.at }))
            )
            .sort((a, b) => a.at - b.at)
            .at(-1)
        : undefined;
      if (open) {
        inject(open.connection, bytes);
        return Promise.resolve({
          connection: open.connection,
          message: open.message,
          outstanding: true,
        });
      }
      return settled((resolve) => {
        rules.push({
          when,
          act: (found) => {
            inject(found.connection, bytes);
            resolve({ ...found, outstanding: false });
          },
        });
      });
    },
    hold(when) {
      return settled((resolve) => {
        rules.push({
          when,
          act: (found) => {
            found.connection.held.push(found);
            resolve({
              ...found,
              release: () => {
                if (!found.connection.browser.destroyed)
                  found.connection.browser.write(found.bytes);
              },
              inject: (bytes) => inject(found.connection, bytes),
            });
          },
        });
      });
    },
    withhold(when) {
      filters.push(when);
    },
    withheldMatching(when) {
      return until(() =>
        connections.flatMap((connection) => connection.withheld).find((message) => when(message))
      );
    },
    forwarded(when) {
      return settled((resolve) => watchers.push({ when, found: resolve }));
    },
    async flood(connection, frame, count, onEach) {
      let written = 0;
      const batch = Math.max(1, Math.floor((4 * 1024 * 1024) / frame.length));
      const full = Buffer.concat(Array.from({ length: Math.min(batch, count) }, () => frame));
      while (written < count && !connection.holder.destroyed && !connection.closed) {
        const size = Math.min(batch, count - written);
        const chunk =
          size * frame.length === full.length ? full : full.subarray(0, size * frame.length);
        connection.toHolder.frames += size;
        connection.toHolder.messages += size;
        connection.toHolder.bytes += chunk.length;
        written += size;
        onEach?.(written);
        if (!connection.holder.write(chunk))
          await new Promise((resolve) => {
            const done = () => {
              connection.holder.off('drain', done);
              connection.holder.off('close', done);
              resolve();
            };
            connection.holder.on('drain', done);
            connection.holder.on('close', done);
          });
      }
      return written;
    },
    close: async () => {
      shut = true;
      rules.length = 0;
      watchers.length = 0;
      for (const cancel of [...cancels]) cancel();
      cancels.clear();
      wake();
      for (const connection of connections) {
        connection.holder.destroy();
        connection.browser.destroy();
      }
      await new Promise((resolve) => server.close(resolve));
    },
  };
}
