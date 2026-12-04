import assert from 'node:assert/strict';
import test from 'node:test';
import vectors from '@ai-ecoverse/slicc-browsers/engine-vectors.json' with { type: 'json' };
import { engine } from '../../packages/sliccy-browser/src/protected.js';

const guard = engine();
const widget = 'https://widget.example.test';
const { plain, mixed } = vectors.pages;
const addressed = vectors.proofs.public;
const observed = { mixed: true, revision: mixed.revision };

function commands(key) {
  return [
    ['DOMStorage.getDOMStorageItems', { storageId: { storageKey: key, isLocalStorage: true } }],
    ['DOMStorage.clear', { storageId: { storageKey: key, isLocalStorage: false } }],
    ['IndexedDB.requestDatabaseNames', { storageKey: key }],
    ['CacheStorage.requestCacheNames', { storageKey: key }],
    ['Storage.clearDataForStorageKey', { storageKey: key, storageTypes: 'local_storage' }],
    [
      'FileSystem.getDirectory',
      { bucketFileSystemLocator: { storageKey: key, pathComponents: [] } },
    ],
  ];
}

function events(key) {
  return [
    [
      'DOMStorage.domStorageItemAdded',
      { storageId: { storageKey: key, isLocalStorage: true }, key: 'k', newValue: 'v' },
    ],
    [
      'Storage.indexedDBContentUpdated',
      { origin: widget, storageKey: key, bucketId: 'b', databaseName: 'd', objectStoreName: 'o' },
    ],
    [
      'Storage.storageBucketCreatedOrUpdated',
      { bucketInfo: { bucket: { storageKey: key, name: 'n' }, id: 'b' } },
    ],
  ];
}

function paths(key, refused) {
  for (const [method, params] of commands(key)) {
    const verdict = guard.command({ method, params, page: plain, addressed });
    if (refused) assert.deepEqual(verdict, { action: 'refuse', reason: 'storage.unscoped' }, key);
    else assert.equal(verdict.action, 'allow', `${method} ${key}`);
  }
  for (const [method, params] of events(key))
    assert.deepEqual(
      guard.event({ method, params, page: plain }),
      { action: refused ? 'drop' : 'pass' },
      `${method} ${key}`
    );
  const result = { storageKey: key };
  assert.deepEqual(
    guard.reply({
      method: 'Storage.getStorageKeyForFrame',
      params: { frameId: 'top' },
      page: mixed,
      addressed,
      observed,
      result,
    }),
    refused ? { action: 'refuse', reason: 'reply.unprojectable' } : { result },
    key
  );
  assert.equal(guard.storageKey(key).protected, refused, key);
}

test('sliccy-browser judges a storage key host that spells an asterisk as %2A by its real host', () => {
  for (const [key, role] of [
    ['http://a%2Ab.example.test/', 'ordinary'],
    ['http://a%2Ab.example.test/^31', 'ordinary'],
    ['https://a%2Ab.echo.sliccy.ai/', 'ordinary'],
    [`${widget}/^0http://a%2Ab.test`, 'ordinary'],
    ['https://get.sliccy.ai/^0https://a%2Ab.example.test', 'ordinary'],
    [`${widget}/^41^52^6https://a%2Ab.test:8443`, 'ordinary'],
    [`${widget}/^41^52^6file://a%2Ab.test`, 'ordinary'],
    ['https://a%2Ab.sliccy.ai/', 'slicc'],
    ['https://%2A%2A.sliccy.ai:8443/', 'slicc'],
    [`${widget}/^0https://%2A.sliccy.ai`, 'slicc'],
    [`https://a%2Ab.sliccy.ai/^0${widget}`, 'slicc'],
    ['chrome://a%2Ab/', 'browser'],
  ]) {
    paths(key, role !== 'ordinary');
    assert.equal(guard.storageKeyClass(key).role, role, key);
  }
});

test('sliccy-browser refuses a storage key with a literal asterisk, another host escape or a file host', () => {
  for (const key of [
    'http://a*b.example.test/',
    'https://*.example.test/',
    `${widget}/^0http://a*b.test`,
    `${widget}/^41^52^6https://a*b.test`,
    'http://a%2ab.example.test/',
    'http://a%252Ab.example.test/',
    'http://a%20b.example.test/',
    'http://a%2Ab%2Eexample.test/',
    `${widget}/^41^52^6https://a%2ab.test`,
    `${widget}/^41^52^6https://a%252Ab.test`,
    'file://server/',
    `${widget}/^0file://server`,
    'file://a%2Ab.test/',
  ]) {
    paths(key, true);
    assert.equal(guard.storageKeyClass(key).role, 'unparseable', key);
  }
  for (const key of ['file:///', `${widget}/^0file://`]) {
    paths(key, true);
    assert.equal(guard.storageKeyClass(key).role, 'file', key);
  }
});
