const WORDS = [
  'account',
  'balance',
  'catalog',
  'delivery',
  'estimate',
  'freight',
  'garden',
  'harbor',
  'invoice',
  'journey',
  'kettle',
  'ledger',
  'market',
  'notice',
  'orchard',
  'parcel',
  'quarter',
  'receipt',
  'season',
  'ticket',
  'umbrella',
  'voyage',
  'warehouse',
  'yield',
  'zenith',
  'the',
  'a',
  'of',
  'and',
  'for',
  'with',
  'from',
  'under',
  'every',
  'shipping',
  'returns',
  'customer',
  'support',
  'monthly',
  'report',
  'regional',
  'office',
  'summary',
  'policy',
  'update',
  'schedule',
];

function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function words(next, count) {
  return Array.from({ length: count }, () => WORDS[Math.floor(next() * WORDS.length)]).join(' ');
}

function title(next, count) {
  const text = words(next, count);
  return text[0].toUpperCase() + text.slice(1);
}

function paragraph(next, index) {
  return `<p>${words(next, 25)} <a href="#p${index}">${words(next, 2)}</a> ${words(next, 20)} <strong>${words(next, 3)}</strong> ${words(next, 15)} <em>${words(next, 2)}</em> ${words(next, 10)}.</p>`;
}

function nestedList(next, prefix) {
  const inner = (depth, path) =>
    Array.from({ length: depth === 0 ? 3 : 2 }, (_, i) => {
      const id = `${path}-${i}`;
      const child =
        depth < 2
          ? `<${depth === 1 ? 'ol' : 'ul'}>${inner(depth + 1, id)}</${depth === 1 ? 'ol' : 'ul'}>`
          : '';
      return `<li><a href="#${id}">${title(next, 2)}</a>${child}</li>`;
    }).join('');
  return `<ul>${inner(0, prefix)}</ul>`;
}

function table(next, caption, rows, columns) {
  const head = Array.from({ length: columns }, (_, c) => `<th scope="col">Column ${c + 1}</th>`);
  const body = Array.from({ length: rows }, (_, r) => {
    const cells = Array.from({ length: columns }, (_, c) => {
      if (c === 0) return `<th scope="row">${caption} ${r + 1}</th>`;
      if (c === 1) return `<td><a href="#${caption}-${r}">${title(next, 2)}</a></td>`;
      if (c === columns - 1 && r % 10 === 0)
        return `<td><button type="button">Details ${r + 1}</button></td>`;
      return `<td>${Math.floor(next() * 100000) / 100} ${words(next, 1)}</td>`;
    });
    return `<tr>${cells.join('')}</tr>`;
  });
  return `<table><caption>${caption}</caption><thead><tr>${head.join('')}</tr></thead><tbody>${body.join('')}</tbody></table>`;
}

function form(next, label, fields) {
  const rows = Array.from({ length: fields }, (_, i) => {
    const id = `${label}-${i}`;
    const name = title(next, 2);
    switch (i % 5) {
      case 0:
        return `<label for="${id}">${name} ${i}</label><input id="${id}" name="${id}" type="text" value="${words(next, 1)}">`;
      case 1:
        return `<label for="${id}">${name} ${i}</label><select id="${id}" name="${id}">${Array.from({ length: 5 }, (_, o) => `<option value="${o}">${title(next, 1)} ${o}</option>`).join('')}</select>`;
      case 2:
        return `<label><input type="checkbox" name="${id}"> ${name} ${i}</label>`;
      case 3:
        return `<fieldset><legend>${name} ${i}</legend>${Array.from({ length: 3 }, (_, o) => `<label><input type="radio" name="${id}" value="${o}"> ${title(next, 1)}</label>`).join('')}</fieldset>`;
      default:
        return `<label for="${id}">${name} ${i}</label><textarea id="${id}" name="${id}">${words(next, 12)}</textarea>`;
    }
  });
  return `<form aria-label="${label}">${rows.join('')}<button type="submit">Submit ${label}</button></form>`;
}

export const FRAMES = 3;

export function timingPage() {
  const next = random(0x51cc);
  const nav = Array.from(
    { length: 24 },
    (_, i) =>
      `<li><a href="#s${i}">Section ${i + 1}</a><ul>${Array.from({ length: 3 }, (_, j) => `<li><a href="#s${i}-${j}">${title(next, 2)}</a></li>`).join('')}</ul></li>`
  ).join('');
  const sections = Array.from({ length: 24 }, (_, i) => {
    const details = `<details><summary>${title(next, 3)}</summary><p>${words(next, 30)}</p></details>`;
    return `<section id="s${i}" aria-labelledby="h${i}"><h2 id="h${i}">${title(next, 4)} ${i + 1}</h2>${paragraph(next, `${i}a`)}${paragraph(next, `${i}b`)}${nestedList(next, `l${i}`)}${paragraph(next, `${i}c`)}${details}</section>`;
  }).join('');
  const frames = Array.from(
    { length: FRAMES },
    (_, i) =>
      `<iframe title="Frame ${i + 1}" src="/frame/${i + 1}" width="600" height="300"></iframe>`
  ).join('');
  const footer = Array.from(
    { length: 4 },
    (_, c) =>
      `<div><h3>${title(next, 2)}</h3><ul>${Array.from({ length: 15 }, (_, i) => `<li><a href="#f${c}-${i}">${title(next, 2)}</a></li>`).join('')}</ul></div>`
  ).join('');
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Timing fixture</title></head><body><header><h1>Regional ledger</h1><nav aria-label="Primary"><ul>${nav}</ul></nav><form role="search"><label for="q">Search</label><input id="q" type="search" name="q"><button type="submit">Search</button></form></header><main><article>${sections}</article><section aria-label="Orders">${table(next, 'Orders', 150, 8)}</section><section aria-label="Checkout">${form(next, 'Checkout', 60)}</section><section aria-label="Frames">${frames}</section></main><footer>${footer}<p>timing-fixture-end</p></footer></body></html>`;
}

export function framePage(index) {
  const next = random(0xf000 + index);
  const nav = Array.from(
    { length: 10 },
    (_, i) => `<li><a href="#n${i}">${title(next, 2)}</a></li>`
  ).join('');
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Frame ${index}</title></head><body><h1>Frame ${index} heading</h1><nav><ul>${nav}</ul></nav>${paragraph(next, `fr${index}`)}${table(next, `Frame${index}`, 40, 5)}${form(next, `Frame${index}`, 10)}<p>frame-${index}-end</p></body></html>`;
}

export function elementCount(html) {
  return (html.match(/<[a-z][a-z0-9]*[\s>]/gi) ?? []).length;
}

export function stats(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  const median = sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
  return { n: sorted.length, min: sorted[0], median, max: sorted[sorted.length - 1] };
}

function ms(value) {
  return value.toFixed(1);
}

function ratio(top, bottom) {
  return bottom > 0 ? (top / bottom).toFixed(3) : 'n/a';
}

const RATIOS = [
  ['B', 'A'],
  ['B', 'C'],
  ['C', 'A'],
  ['D', 'C'],
  ['D', 'B'],
  ['E', 'C'],
  ['E', 'B'],
  ['E', 'D'],
];

export function timingTable(commands, arms, samples) {
  const lines = [
    '| command | arm | n | min ms | median ms | max ms |',
    '| --- | --- | ---: | ---: | ---: | ---: |',
  ];
  const medians = {};
  for (const command of commands) {
    medians[command] = {};
    for (const arm of arms) {
      const row = stats(samples[arm][command]);
      medians[command][arm] = row.median;
      lines.push(
        `| ${command} | ${arm} | ${row.n} | ${ms(row.min)} | ${ms(row.median)} | ${ms(row.max)} |`
      );
    }
  }
  const pairs = RATIOS.filter(([top, bottom]) => arms.includes(top) && arms.includes(bottom));
  lines.push(
    '',
    `| command | ${pairs.map(([top, bottom]) => `${top}/${bottom} median`).join(' | ')} |`,
    `| --- | ${pairs.map(() => '---:').join(' | ')} |`
  );
  for (const command of commands) {
    const row = pairs.map(([top, bottom]) =>
      ratio(medians[command][top], medians[command][bottom])
    );
    lines.push(`| ${command} | ${row.join(' | ')} |`);
  }
  return lines.join('\n');
}
