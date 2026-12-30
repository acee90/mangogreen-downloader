(function (root) {
  'use strict';

  const DEFAULT_SETTINGS = Object.freeze({
    serverUrl: 'http://127.0.0.1:8081',
    quality: 'best',
    format: 'any',
    usePageTitlePrefix: true,
    autoThumbnails: true,
  });

  const IGNORED_EXTENSIONS = new Set([
    'ts', 'm4s', 'vtt', 'srt', 'ass', 'ssa', 'sub', 'key',
    'jpg', 'jpeg', 'png', 'gif', 'webp', 'svg', 'ico', 'avif',
    'woff', 'woff2', 'ttf', 'otf', 'eot',
    'css', 'js', 'mjs', 'map', 'json', 'xml', 'txt', 'html', 'htm',
  ]);

  const IGNORED_MIME_EXACT = new Set([
    'video/mp2t',
    'video/iso.segment',
  ]);

  const HLS_MIME_TYPES = new Set([
    'application/vnd.apple.mpegurl',
    'application/x-mpegurl',
    'audio/mpegurl',
    'audio/x-mpegurl',
  ]);

  const DASH_MIME_TYPES = new Set([
    'application/dash+xml',
  ]);

  const VIDEO_EXTENSIONS = new Set([
    'mp4', 'webm', 'mkv', 'mov', 'm4v', 'flv', 'ogv',
  ]);

  const AUDIO_EXTENSIONS = new Set([
    'm4a', 'mp3', 'aac', 'ogg', 'opus', 'flac', 'wav',
  ]);

  const MIN_DIRECT_MEDIA_BYTES = 65536;

  const HEADER_CANONICAL_NAMES = {
    'referer': 'Referer',
    'origin': 'Origin',
    'cookie': 'Cookie',
    'user-agent': 'User-Agent',
    'authorization': 'Authorization',
  };

  function normalizeServerUrl(serverUrl) {
    const raw = typeof serverUrl === 'string' ? serverUrl.trim() : '';
    const base = raw || DEFAULT_SETTINGS.serverUrl;
    return base.replace(/\/+$/, '');
  }

  function isLocalEngine(serverUrl) {
    try {
      const url = new URL(normalizeServerUrl(serverUrl));
      return ['http:', 'https:'].includes(url.protocol) &&
        ['127.0.0.1', 'localhost'].includes(url.hostname) && !url.username && !url.password;
    } catch {
      return false;
    }
  }

  // Login details may leave the browser only over HTTPS or to this computer.
  function canCarryLogin(serverUrl) {
    try {
      const url = new URL(normalizeServerUrl(serverUrl));
      return url.protocol === 'https:' || ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname);
    } catch {
      return false;
    }
  }

  function extractExtension(url) {
    try {
      const parsed = new URL(url);
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
        return null;
      }
      const pathname = parsed.pathname || '';
      const lastSegment = pathname.split('/').pop() || '';
      const dotIndex = lastSegment.lastIndexOf('.');
      if (dotIndex <= 0 || dotIndex === lastSegment.length - 1) {
        return '';
      }
      return lastSegment.slice(dotIndex + 1).toLowerCase();
    } catch {
      return null;
    }
  }

  function normalizeMimeType(contentType) {
    if (typeof contentType !== 'string') {
      return '';
    }
    return contentType.split(';', 1)[0].trim().toLowerCase();
  }

  function parseContentLength(value) {
    if (value === null || value === undefined || value === '') {
      return null;
    }
    const num = Number(value);
    if (!Number.isFinite(num) || num < 0) {
      return null;
    }
    return Math.floor(num);
  }

  function classifyMedia(url, contentType, contentLength, ignoredPrefix) {
    if (typeof url !== 'string' || !url) {
      return null;
    }

    const ignoredBase = typeof ignoredPrefix === 'string' && ignoredPrefix.trim()
      ? normalizeServerUrl(ignoredPrefix)
      : '';
    if (ignoredBase && (url === ignoredBase || url.startsWith(ignoredBase + '/'))) {
      return null;
    }

    const ext = extractExtension(url);
    if (ext === null) {
      return null;
    }

    const mime = normalizeMimeType(contentType);
    if (ext && IGNORED_EXTENSIONS.has(ext)) {
      return null;
    }
    if (mime && IGNORED_MIME_EXACT.has(mime)) {
      return null;
    }

    if (ext === 'm3u8' || HLS_MIME_TYPES.has(mime)) {
      return { kind: 'hls', label: 'HLS', directDownloadable: false, previewable: true, ext: 'm3u8' };
    }

    if (ext === 'mpd' || DASH_MIME_TYPES.has(mime)) {
      return { kind: 'dash', label: 'DASH', directDownloadable: false, previewable: false, ext: 'mpd' };
    }

    const size = parseContentLength(contentLength);
    if (size !== null && size > 0 && size < MIN_DIRECT_MEDIA_BYTES) {
      return null;
    }

    if (VIDEO_EXTENSIONS.has(ext) || mime.startsWith('video/')) {
      const resolvedExt = VIDEO_EXTENSIONS.has(ext) ? ext : (mime.slice(6).split('+')[0] || 'mp4');
      return {
        kind: 'video',
        label: VIDEO_EXTENSIONS.has(ext) ? ext.toUpperCase() : 'VIDEO',
        directDownloadable: true,
        previewable: true,
        ext: resolvedExt,
      };
    }

    if (AUDIO_EXTENSIONS.has(ext) || mime.startsWith('audio/')) {
      const resolvedExt = AUDIO_EXTENSIONS.has(ext) ? ext : (mime.slice(6).split('+')[0] || 'm4a');
      return {
        kind: 'audio',
        label: AUDIO_EXTENSIONS.has(ext) ? ext.toUpperCase() : 'AUDIO',
        directDownloadable: true,
        previewable: true,
        ext: resolvedExt,
      };
    }

    return null;
  }

  function extractDownloadHeaders(requestHeaders) {
    const result = {};
    if (!Array.isArray(requestHeaders)) {
      return result;
    }
    for (const entry of requestHeaders) {
      if (!entry || typeof entry.name !== 'string') {
        continue;
      }
      const canonical = HEADER_CANONICAL_NAMES[entry.name.toLowerCase()];
      if (!canonical) {
        continue;
      }
      const value = typeof entry.value === 'string' ? entry.value.trim() : '';
      if (value) {
        result[canonical] = value;
      }
    }
    return result;
  }

  function sanitizeNamePrefix(title, maxLen) {
    const limit = typeof maxLen === 'number' && maxLen > 0 ? maxLen : 80;
    if (typeof title !== 'string') {
      return '';
    }
    const cleaned = title
      .replace(/[\x00-\x1f\x7f]/g, ' ')
      .replace(/[/\\:*?"<>|%]/g, ' ')
      .replace(/\s+/g, ' ')
      .trim()
      .replace(/^[.\s]+|[.\s]+$/g, '');
    if (!cleaned) {
      return '';
    }
    return cleaned.slice(0, limit).replace(/[.\s]+$/g, '');
  }

  function buildEngineAddPayload(item, settings, tabTitle) {
    const merged = Object.assign({}, DEFAULT_SETTINGS, settings || {});
    const isAudio = item && item.kind === 'audio';
    const prefix = merged.usePageTitlePrefix ? sanitizeNamePrefix(tabTitle || '') : '';
    const payload = {
      url: item.url,
      download_type: isAudio ? 'audio' : 'video',
      quality: isAudio ? 'best' : (merged.quality || 'best'),
      format: isAudio ? 'auto' : (merged.format || 'any'),
      auto_start: true,
      custom_name_prefix: prefix,
    };

    if (item && item.headers && typeof item.headers === 'object' && Object.keys(item.headers).length > 0) {
      payload.ytdl_options_overrides = {
        http_headers: Object.assign({}, item.headers),
      };
      if (!canCarryLogin(merged.serverUrl)) {
        delete payload.ytdl_options_overrides.http_headers.Cookie;
        delete payload.ytdl_options_overrides.http_headers.Authorization;
      }
    }

    return payload;
  }

  function formatBytes(bytes) {
    const num = parseContentLength(bytes);
    if (num === null || num === 0) {
      return '';
    }
    const units = ['B', 'KB', 'MB', 'GB'];
    let value = num;
    let idx = 0;
    while (value >= 1024 && idx < units.length - 1) {
      value /= 1024;
      idx += 1;
    }
    return idx === 0 ? `${value} ${units[idx]}` : `${value.toFixed(1)} ${units[idx]}`;
  }

  function shortDisplayName(url) {
    try {
      const parsed = new URL(url);
      const parts = parsed.pathname.split('/').filter(Boolean);
      const tail = parts.length > 0 ? parts[parts.length - 1] : parsed.hostname;
      return decodeURIComponent(tail).slice(0, 80) || parsed.hostname;
    } catch {
      return String(url || '').slice(0, 80);
    }
  }

  function applyPreviewHeaders(requestHeaders, previewHeaders) {
    const incoming = Array.isArray(requestHeaders) ? requestHeaders : [];
    const overrides = previewHeaders && typeof previewHeaders === 'object' ? previewHeaders : {};
    const managedKeys = ['Referer', 'Origin', 'Authorization', 'Cookie'];
    const replaceSet = new Set();

    for (const key of managedKeys) {
      const val = typeof overrides[key] === 'string' ? overrides[key].trim() : '';
      if (val) {
        replaceSet.add(key.toLowerCase());
      }
    }

    const next = [];
    for (const entry of incoming) {
      if (!entry || typeof entry.name !== 'string') {
        continue;
      }
      const lowerName = entry.name.toLowerCase();
      const val = typeof entry.value === 'string' ? entry.value : '';
      if (lowerName === 'origin' && val.toLowerCase().startsWith('moz-extension://')) {
        continue;
      }
      if (replaceSet.has(lowerName)) {
        continue;
      }
      next.push({ name: entry.name, value: val });
    }

    for (const key of managedKeys) {
      const val = typeof overrides[key] === 'string' ? overrides[key].trim() : '';
      if (val) {
        next.push({ name: key, value: val });
      }
    }

    return next;
  }

  function applyPreviewCorsHeaders(responseHeaders, allowedOrigin) {
    const incoming = Array.isArray(responseHeaders) ? responseHeaders : [];
    const next = [];
    for (const entry of incoming) {
      if (!entry || typeof entry.name !== 'string') {
        continue;
      }
      const lowerName = entry.name.toLowerCase();
      if (
        lowerName === 'access-control-allow-origin' ||
        lowerName === 'access-control-allow-credentials'
      ) {
        continue;
      }
      next.push({ name: entry.name, value: typeof entry.value === 'string' ? entry.value : '' });
    }
    const origin = typeof allowedOrigin === 'string' && allowedOrigin.trim() ? allowedOrigin.trim() : '*';
    next.push({ name: 'Access-Control-Allow-Origin', value: origin });
    next.push({ name: 'Access-Control-Allow-Credentials', value: 'true' });
    return next;
  }

  function formatDuration(seconds) {
    if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds <= 0) {
      return '';
    }
    const total = Math.floor(seconds);
    const hrs = Math.floor(total / 3600);
    const mins = Math.floor((total % 3600) / 60);
    const secs = total % 60;
    const pad = (n) => String(n).padStart(2, '0');
    if (hrs > 0) {
      return `${hrs}:${pad(mins)}:${pad(secs)}`;
    }
    return `${mins}:${pad(secs)}`;
  }

  function formatSpeed(bytesPerSec) {
    if (typeof bytesPerSec !== 'number' || !Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
      return '';
    }
    const formatted = formatBytes(bytesPerSec);
    return formatted ? `${formatted}/s` : '';
  }

  function formatPercent(percent) {
    if (typeof percent !== 'number' || !Number.isFinite(percent) || percent < 0) {
      return '';
    }
    const clamped = Math.min(100, Math.max(0, percent));
    return `${clamped.toFixed(1)}%`;
  }

  function groupDownloads(queue, pending) {
    const running = [];
    const waiting = [];
    for (const entry of queue) {
      if (entry.status === 'queued' || entry.status === 'scheduled') {
        waiting.push(entry);
      } else {
        running.push(entry);
      }
    }
    // The pending collection is authoritative for older records without a status.
    for (const entry of pending) {
      waiting.push({ ...entry, status: 'pending' });
    }
    return { running, waiting };
  }

  const api = {
    DEFAULT_SETTINGS,
    classifyMedia,
    extractDownloadHeaders,
    applyPreviewHeaders,
    applyPreviewCorsHeaders,
    sanitizeNamePrefix,
    buildEngineAddPayload,
    normalizeServerUrl,
    isLocalEngine,
    canCarryLogin,
    formatBytes,
    formatDuration,
    formatSpeed,
    formatPercent,
    groupDownloads,
    shortDisplayName,
  };

  root.MediaMatcher = api;
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  }
})(typeof globalThis !== 'undefined' ? globalThis : this);
