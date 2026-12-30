'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const {
  DEFAULT_SETTINGS,
  classifyMedia,
  extractDownloadHeaders,
  applyPreviewHeaders,
  applyPreviewCorsHeaders,
  sanitizeNamePrefix,
  buildEngineAddPayload,
  normalizeServerUrl,
  formatBytes,
  formatDuration,
  formatSpeed,
  formatPercent,
  groupDownloads,
  shortDisplayName,
} = require('../media_matcher.js');

test('downloads waiting for a slot, a broadcast or a manual start are not counted as running', () => {
  const queue = ['preparing', 'queued', 'downloading', 'queued', 'postprocessing', 'scheduled']
    .map((status, id) => ({ id, status }));
  const manual = { id: 6 };
  assert.deepEqual(groupDownloads(queue, [manual]), {
    running: [queue[0], queue[2], queue[4]],
    waiting: [queue[1], queue[3], queue[5], { id: 6, status: 'pending' }],
  });
});

test('DEFAULT_SETTINGS enables autoThumbnails by default', () => {
  assert.equal(DEFAULT_SETTINGS.autoThumbnails, true);
});

test('classifyMedia detects HLS manifests with and without size/query', () => {
  const hlsByExt = classifyMedia('https://cdn.example.com/v/master.m3u8?token=abc', 'text/plain', '1024', 'http://127.0.0.1:8081');
  assert.deepEqual(hlsByExt, {
    kind: 'hls',
    label: 'HLS',
    directDownloadable: false,
    previewable: true,
    ext: 'm3u8',
  });

  const hlsByMime = classifyMedia('https://cdn.example.com/stream/playlist', 'application/vnd.apple.mpegurl; charset=utf-8', '512', '');
  assert.deepEqual(hlsByMime, {
    kind: 'hls',
    label: 'HLS',
    directDownloadable: false,
    previewable: true,
    ext: 'm3u8',
  });
});

test('classifyMedia detects DASH manifests by extension or MIME', () => {
  assert.deepEqual(
    classifyMedia('https://cdn.example.com/manifest.mpd', 'application/dash+xml', '2048', ''),
    { kind: 'dash', label: 'DASH', directDownloadable: false, previewable: false, ext: 'mpd' }
  );
  assert.deepEqual(
    classifyMedia('https://cdn.example.com/dash', 'application/dash+xml', '', ''),
    { kind: 'dash', label: 'DASH', directDownloadable: false, previewable: false, ext: 'mpd' }
  );
});

test('classifyMedia detects direct video and audio streams and filters tiny init chunks', () => {
  const mp4 = classifyMedia('https://cdn.example.com/video.mp4?id=1', 'video/mp4', '10485760', '');
  assert.deepEqual(mp4, {
    kind: 'video',
    label: 'MP4',
    directDownloadable: true,
    previewable: true,
    ext: 'mp4',
  });

  const mimeOnlyVideo = classifyMedia('https://cdn.example.com/media?id=99', 'video/webm', '2097152', '');
  assert.deepEqual(mimeOnlyVideo, {
    kind: 'video',
    label: 'VIDEO',
    directDownloadable: true,
    previewable: true,
    ext: 'webm',
  });

  const octetStreamMp4 = classifyMedia('https://cdn.example.com/file/movie.mp4', 'application/octet-stream', '5000000', '');
  assert.deepEqual(octetStreamMp4, {
    kind: 'video',
    label: 'MP4',
    directDownloadable: true,
    previewable: true,
    ext: 'mp4',
  });

  const m4a = classifyMedia('https://cdn.example.com/audio/track.m4a', 'audio/mp4', '1048576', '');
  assert.deepEqual(m4a, {
    kind: 'audio',
    label: 'M4A',
    directDownloadable: true,
    previewable: true,
    ext: 'm4a',
  });

  // Small init segment (< 64 KB) must be ignored
  assert.equal(classifyMedia('https://cdn.example.com/init.mp4', 'video/mp4', '1024', ''), null);
});

test('classifyMedia rejects segments, non-media, non-http, and engine URLs', () => {
  assert.equal(classifyMedia('https://cdn.example.com/seg-001.ts', 'video/mp2t', '500000', ''), null);
  assert.equal(classifyMedia('https://cdn.example.com/chunk.m4s', 'video/iso.segment', '500000', ''), null);
  assert.equal(classifyMedia('https://cdn.example.com/chunk', 'video/mp2t', '500000', ''), null);
  assert.equal(classifyMedia('https://cdn.example.com/sub.vtt', 'text/vtt', '2000', ''), null);
  assert.equal(classifyMedia('https://cdn.example.com/poster.jpg', 'image/jpeg', '100000', ''), null);
  assert.equal(classifyMedia('blob:https://example.com/1234', 'video/mp4', '1000000', ''), null);
  assert.equal(classifyMedia('http://127.0.0.1:8081/download/movie.mp4', 'video/mp4', '5000000', 'http://127.0.0.1:8081/'), null);
});

test('extractDownloadHeaders preserves auth/session headers case-insensitively and ignores others', () => {
  const headers = extractDownloadHeaders([
    { name: 'referer', value: 'https://player.example.com/watch' },
    { name: 'ORIGIN', value: 'https://player.example.com' },
    { name: 'Cookie', value: 'sid=abc123' },
    { name: 'user-agent', value: 'Mozilla/5.0 Test' },
    { name: 'Authorization', value: 'Bearer xyz' },
    { name: 'Accept', value: '*/*' },
    { name: 'Host', value: 'cdn.example.com' },
    { name: 'Cookie', value: '   ' },
  ]);

  assert.deepEqual(headers, {
    Referer: 'https://player.example.com/watch',
    Origin: 'https://player.example.com',
    Cookie: 'sid=abc123',
    'User-Agent': 'Mozilla/5.0 Test',
    Authorization: 'Bearer xyz',
  });
});

test('applyPreviewHeaders strips moz-extension Origin, injects preview headers, and keeps Range/Accept', () => {
  const updated = applyPreviewHeaders(
    [
      { name: 'Accept', value: '*/*' },
      { name: 'Range', value: 'bytes=0-1023' },
      { name: 'Origin', value: 'moz-extension://1111-2222' },
      { name: 'Referer', value: 'https://stale.example/' },
      { name: 'User-Agent', value: 'Firefox/130' },
    ],
    {
      Referer: 'https://player.example.com/watch',
      Origin: 'https://player.example.com',
      Cookie: 'sid=secret',
      Authorization: 'Bearer tok',
    }
  );

  assert.deepEqual(updated, [
    { name: 'Accept', value: '*/*' },
    { name: 'Range', value: 'bytes=0-1023' },
    { name: 'User-Agent', value: 'Firefox/130' },
    { name: 'Referer', value: 'https://player.example.com/watch' },
    { name: 'Origin', value: 'https://player.example.com' },
    { name: 'Authorization', value: 'Bearer tok' },
    { name: 'Cookie', value: 'sid=secret' },
  ]);

  // Even without override Origin, moz-extension:// Origin must be stripped
  const strippedOnly = applyPreviewHeaders(
    [
      { name: 'Origin', value: 'moz-extension://1111-2222' },
      { name: 'Range', value: 'bytes=0-10' },
    ],
    {}
  );
  assert.deepEqual(strippedOnly, [{ name: 'Range', value: 'bytes=0-10' }]);
});

test('applyPreviewCorsHeaders replaces existing CORS headers for sidebar canvas capture', () => {
  const updated = applyPreviewCorsHeaders(
    [
      { name: 'Content-Type', value: 'video/mp4' },
      { name: 'access-control-allow-origin', value: 'https://other.example' },
      { name: 'Access-Control-Allow-Credentials', value: 'false' },
    ],
    'moz-extension://abcd-ef01'
  );

  assert.deepEqual(updated, [
    { name: 'Content-Type', value: 'video/mp4' },
    { name: 'Access-Control-Allow-Origin', value: 'moz-extension://abcd-ef01' },
    { name: 'Access-Control-Allow-Credentials', value: 'true' },
  ]);
});

test('sanitizeNamePrefix strips unsafe filename and template characters including %', () => {
  assert.equal(
    sanitizeNamePrefix('  ../강의 100% 완료: "테스트" <Part 1/2> | *.mp4  '),
    '강의 100 완료 테스트 Part 1 2 .mp4'
  );
  assert.equal(sanitizeNamePrefix('%(title)s / \\ : * ? " < > | \n\t ok'), '(title)s ok');
  assert.equal(sanitizeNamePrefix('...'), '');
  assert.equal(sanitizeNamePrefix('a'.repeat(120), 40).length, 40);
});

test('buildEngineAddPayload generates valid /add payloads for video, HLS, and audio', () => {
  const hlsPayload = buildEngineAddPayload(
    {
      url: 'https://cdn.example.com/master.m3u8',
      kind: 'hls',
      headers: {
        Referer: 'https://site.example.com/',
        Cookie: 'session=1',
      },
    },
    { quality: '1080', format: 'mp4', usePageTitlePrefix: true },
    'Episode 01: 100% Test'
  );

  assert.deepEqual(hlsPayload, {
    url: 'https://cdn.example.com/master.m3u8',
    download_type: 'video',
    quality: '1080',
    format: 'mp4',
    auto_start: true,
    custom_name_prefix: 'Episode 01 100 Test',
    ytdl_options_overrides: {
      http_headers: {
        Referer: 'https://site.example.com/',
        Cookie: 'session=1',
      },
    },
  });

  const audioNoHeadersPayload = buildEngineAddPayload(
    {
      url: 'https://cdn.example.com/sound.mp3',
      kind: 'audio',
      headers: {},
    },
    DEFAULT_SETTINGS,
    'Audio Title'
  );

  assert.deepEqual(audioNoHeadersPayload, {
    url: 'https://cdn.example.com/sound.mp3',
    download_type: 'audio',
    quality: 'best',
    format: 'auto',
    auto_start: true,
    custom_name_prefix: 'Audio Title',
  });
  assert.equal('ytdl_options_overrides' in audioNoHeadersPayload, false);
});

test('helper utilities normalize URLs, format sizes/durations, and shorten names', () => {
  assert.equal(normalizeServerUrl('http://127.0.0.1:8081///'), 'http://127.0.0.1:8081');
  assert.equal(normalizeServerUrl(''), DEFAULT_SETTINGS.serverUrl);
  assert.equal(formatBytes(0), '');
  assert.equal(formatBytes(1536), '1.5 KB');
  assert.equal(formatDuration(0), '');
  assert.equal(formatDuration(-5), '');
  assert.equal(formatDuration(NaN), '');
  assert.equal(formatDuration(65), '1:05');
  assert.equal(formatDuration(3661), '1:01:01');
  assert.equal(formatSpeed(0), '');
  assert.equal(formatSpeed(-10), '');
  assert.equal(formatSpeed(NaN), '');
  assert.equal(formatSpeed(2097152), '2.0 MB/s');
  assert.equal(formatPercent(-1), '');
  assert.equal(formatPercent(NaN), '');
  assert.equal(formatPercent(22.34), '22.3%');
  assert.equal(formatPercent(120), '100.0%');
  assert.equal(shortDisplayName('https://cdn.example.com/path/my%20video.mp4?token=1'), 'my video.mp4');
});

test('login details go only to this computer or over https', () => {
  const item = { url: 'https://cdn.example.com/a.mp4', kind: 'video',
    headers: { Referer: 'https://example.com/', Cookie: 'session=1', Authorization: 'Bearer x' } };
  const sent = (serverUrl) => Object.keys(
    buildEngineAddPayload(item, { serverUrl }, '').ytdl_options_overrides.http_headers);
  for (const url of ['http://127.0.0.1:8081', 'http://localhost:8081', 'http://[::1]:8081', 'https://nas.example.com']) {
    assert.deepEqual(sent(url), ['Referer', 'Cookie', 'Authorization'], url);
  }
  for (const url of ['http://192.168.0.5:8081', 'http://localhost.example.org', 'not a url']) {
    assert.deepEqual(sent(url), ['Referer'], url);
  }
  assert.equal(item.headers.Cookie, 'session=1');
});
