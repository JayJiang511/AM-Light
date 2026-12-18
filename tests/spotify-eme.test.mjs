import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const source = readFileSync(process.env.SPOTIFY_TEST_SOURCE || new URL('../src/spotify_player.rs', import.meta.url), 'utf8');
const section = source.slice(source.indexOf('  function b64ToBytes('), source.indexOf('  function findSegmentIndex('));
assert.ok(section.includes('async function setupWidevine('), 'extract actual embedded browser code');

function fixture() {
  const box = new Uint8Array(32);
  box.set([0, 0, 0, 32, 112, 115, 115, 104]);
  const encrypted = box.slice();
  encrypted[31] = 7; // opaque synthetic test bytes; no actual media data
  return { box, encrypted };
}

async function start({hasInit, manifest}) {
  const calls = [], events = [], listeners = {};
  const keys = {
    createSession() {
      return {
        keyStatuses: new Map(),
        addEventListener() {},
        async generateRequest(type, data) { calls.push({type, data: [...data]}); }
      };
    }
  };
  const nav = { async requestMediaKeySystemAccess() {
    return { async createMediaKeys() { return keys; } };
  }};
  const audio = { currentTime: 0, async setMediaKeys() {}, addEventListener(name, fn) { listeners[name] = fn; }};
  const setup = new Function('navigator','ensureCert','postEvent','fetch','HDRS',section+'\nreturn setupWidevine;')(
    nav, async () => null, event => events.push(event), () => { throw new Error('test must never use network'); }, {});
  const session = {gen: 1, meta: {hasInit}, alive: true, licenseRateLimited: false, audio, requestedInitKeys: new Set(), keySessions: []};
  await setup(session, 'audio/mp4', manifest ? Buffer.from(manifest).toString('base64') : '');
  function emit(data) { listeners.encrypted({initDataType:'cenc',initData:data}); }
  return {calls, emit, session, events};
}

test('with an initialization segment, wait for real media encrypted event instead of eager manifest authorization', async () => {
  const {box, encrypted} = fixture();
  const h = await start({hasInit:true, manifest:box});
  assert.equal(h.calls.length, 0, 'must not start separate manifest session when initialization segment exists');
  h.emit(encrypted);
  assert.deepEqual(h.calls, [{type:'cenc', data:[...encrypted]}]);
});

test('with an initialization segment, distinct encrypted events remain independently authorized and exact repeats are ignored', async () => {
  const {box, encrypted} = fixture();
  const h = await start({hasInit:true, manifest:box});
  h.emit(encrypted); h.emit(encrypted); h.emit(box);
  assert.deepEqual(h.calls, [{type:'cenc',data:[...encrypted]},{type:'cenc',data:[...box]}]);
});

test('without an initialization segment, preserve manifest initialization and exact event deduplication', async () => {
  const {box, encrypted} = fixture();
  const h = await start({hasInit:false, manifest:box});
  assert.equal(h.calls.length,1);
  h.emit(box); h.emit(encrypted);
  assert.deepEqual(h.calls, [{type:'cenc',data:[...box]},{type:'cenc',data:[...encrypted]}]);
});

test('without any manifest data, use the encrypted event normally', async () => {
  const {encrypted} = fixture();
  const h = await start({hasInit:true});
  h.emit(encrypted);
  assert.deepEqual(h.calls, [{type:'cenc',data:[...encrypted]}]);
});

test('late encrypted event cannot authorize a closed generation', async () => {
  const {box} = fixture();
  const h = await start({hasInit:true});
  h.session.alive = false; h.emit(box);
  assert.equal(h.calls.length,0);
});
