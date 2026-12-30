'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');
const MediaMatcher = require('../media_matcher.js');
const background = fs.readFileSync(path.join(__dirname, '../background.js'), 'utf8');

function extension() {
  const event = { addListener() {} };
  let dispatch;
  const state = { online: false, starts: 0, posts: [], payloads: [], failPost: false, readFailure: null };
  const browser = {
    storage: { local: { get: async () => ({}) }, onChanged: event },
    browserAction: { onClicked: event },
    tabs: { onRemoved: event, onUpdated: event },
    webRequest: { onBeforeSendHeaders: event, onHeadersReceived: event, onCompleted: event, onErrorOccurred: event },
    runtime: {
      onMessage: { addListener(fn) { dispatch = fn; } },
      async sendNativeMessage(host, msg) {
        assert.equal(host, 'org.metube.engine');
        assert.equal(JSON.stringify(msg), '{"action":"start"}');
        state.starts++;
        state.online = true;
        return { ok: true };
      },
    },
  };
  async function fetch(url, options) {
    if (options.method === 'POST') {
      state.posts.push(url);
      state.payloads.push(JSON.parse(options.body));
      if (state.failPost) throw new Error('Lost response');
    }
    if (state.readFailure === 'timeout') throw new DOMException('Request aborted', 'AbortError');
    if (!state.online) throw new Error('Connection refused');
    return { ok: true, status: 200, json: async () => state.readFailure === 'invalid' ? {} :
      ({ version: 'test', queue: [], done: [{ title: 'saved' }] }),
      text: async () => '{"status":"ok"}' };
  }
  vm.runInNewContext(background, { browser, MediaMatcher, fetch, AbortController, URL, setTimeout, clearTimeout });
  return { state, send: (type, args = {}) => dispatch({ type, ...args }) };
}

const video = { item: { url: 'https://example.org/movie.mp4', kind: 'video' } };

test('automatic health and history reads never start a sleeping engine; completed history stays visible', async () => {
  const { state, send } = extension();
  state.online = true;
  assert.ok((await send('getEngineHistory')).ok);
  state.online = false;
  assert.equal((await send('checkEngineHealth')).ok, false);
  const asleep = await send('getEngineHistory');
  assert.equal(asleep.code, 'LOCAL_OFFLINE');
  assert.equal(asleep.done[0].title, 'saved');
  assert.equal(state.starts, 0);
});

test('simultaneous download requests share one wake and each submit exactly once', async () => {
  const { state, send } = extension();
  const replies = await Promise.all([send('sendToEngine', video), send('sendToEngine', video)]);
  assert.ok(replies.every((reply) => reply.ok));
  assert.equal(state.starts, 1);
  assert.equal(state.posts.length, 2);
  state.failPost = true;
  assert.equal((await send('sendToEngine', video)).ok, false);
  assert.equal(state.posts.length, 3);
  assert.equal(state.starts, 1);
});

test('remote servers and lookalike hostnames never invoke the local helper', async () => {
  const { state, send } = extension();
  const settings = { serverUrl: 'https://localhost.example.org' };
  assert.equal((await send('sendToEngine', { ...video, settings })).ok, false);
  assert.equal(state.starts, 0);
  assert.deepEqual(state.posts, ['https://localhost.example.org/add']);
});

test('an unresponsive local engine times out without appearing to be asleep', async () => {
  const { state, send } = extension();
  state.online = true;
  state.readFailure = 'timeout';
  assert.equal((await send('getEngineHistory')).code, 'TIMEOUT');
  assert.equal((await send('checkEngineHealth')).code, 'TIMEOUT');
  state.readFailure = 'invalid';
  assert.equal((await send('getEngineHistory')).code, 'INVALID_RESPONSE');
  assert.equal(state.starts, 0);
});

test('retry wakes the local engine and sends only the failed download ID', async () => {
  const { state, send } = extension();
  const url = video.item.url;
  assert.ok((await send('retryEngineItem', { url })).ok);
  assert.equal(state.starts, 1);
  assert.deepEqual(state.posts, [MediaMatcher.DEFAULT_SETTINGS.serverUrl + '/retry']);
  assert.deepEqual(state.payloads, [{ id: url }]);
  state.failPost = true;
  assert.equal((await send('retryEngineItem', { url })).ok, false);
  assert.equal(state.posts.length, 2);
});
