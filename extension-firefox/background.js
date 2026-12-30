(function () {
  'use strict';

  const MAX_ITEMS_PER_TAB = 50;
  const MAX_PENDING_REQUESTS = 500;
  const MAX_SENT_PAYLOADS = 50;
  const HEALTH_TIMEOUT_MS = 3000;
  const PREVIEW_TTL_MS = 10 * 60 * 1000;

  let currentSettings = Object.assign({}, MediaMatcher.DEFAULT_SETTINGS);
  let activePreview = null;
  const pendingRequests = new Map();
  const tabMedia = new Map();
  const tabLastPageKey = new Map();
  const startingEngines = new Map();
  // Kept in memory only, so that a failed download can be sent again with its headers.
  const sentPayloads = new Map();
  let lastCompleted = null;
  // One login token for each engine address. The password itself is not kept.
  let engineLogins = {};
  const loginsLoaded = browser.storage.local.get('engineLogins')
    .then((stored) => { engineLogins = stored?.engineLogins || {}; })
    .catch(() => {});

  async function engineFetch(base, path, options) {
    await loginsLoaded;
    const headers = Object.assign({}, options.headers);
    if (engineLogins[base]) {
      headers.Authorization = `Bearer ${engineLogins[base]}`;
    }
    return fetch(`${base}/${path}`, Object.assign({}, options, { headers }));
  }

  function loginRequired() {
    return { ok: false, code: 'LOGIN_REQUIRED', error: '엔진의 비밀번호로 로그인하세요.' };
  }

  async function loginEngine(serverUrl, password) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    try {
      const response = await fetch(`${base}/login`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ password, want_token: true }),
      });
      const data = await response.json();
      if (!response.ok) {
        return { ok: false, error: data.msg || `HTTP ${response.status}` };
      }
      await loginsLoaded;
      engineLogins = Object.assign({}, engineLogins, { [base]: data.token || '' });
      await browser.storage.local.set({ engineLogins });
      return { ok: true };
    } catch {
      return { ok: false, error: '엔진에 연결할 수 없습니다.' };
    }
  }

  async function loadSettings() {
    try {
      const stored = await browser.storage.local.get(Object.keys(MediaMatcher.DEFAULT_SETTINGS));
      currentSettings = Object.assign({}, MediaMatcher.DEFAULT_SETTINGS, stored || {});
    } catch {
      currentSettings = Object.assign({}, MediaMatcher.DEFAULT_SETTINGS);
    }
  }

  loadSettings();

  browser.storage.onChanged.addListener((changes, areaName) => {
    if (areaName !== 'local') {
      return;
    }
    const next = Object.assign({}, currentSettings);
    for (const key of Object.keys(MediaMatcher.DEFAULT_SETTINGS)) {
      if (changes[key] && 'newValue' in changes[key]) {
        next[key] = changes[key].newValue;
      }
    }
    currentSettings = next;
  });

  function prunePendingRequests() {
    if (pendingRequests.size <= MAX_PENDING_REQUESTS) {
      return;
    }
    const cutoff = Date.now() - 60000;
    for (const [reqId, entry] of pendingRequests.entries()) {
      if (entry.timestamp < cutoff || pendingRequests.size > MAX_PENDING_REQUESTS) {
        pendingRequests.delete(reqId);
      }
    }
  }

  function updateBadge(tabId) {
    if (typeof tabId !== 'number' || tabId < 0) {
      return;
    }
    const items = tabMedia.get(tabId);
    const count = items ? items.length : 0;
    browser.browserAction.setBadgeText({
      tabId,
      text: count > 0 ? String(count) : '',
    }).catch(() => {});
    if (count > 0) {
      browser.browserAction.setBadgeBackgroundColor({
        tabId,
        color: '#0d6efd',
      }).catch(() => {});
    }
  }

  function getHeaderValue(headers, targetName) {
    if (!Array.isArray(headers)) {
      return '';
    }
    const lower = targetName.toLowerCase();
    for (const h of headers) {
      if (h && typeof h.name === 'string' && h.name.toLowerCase() === lower) {
        return typeof h.value === 'string' ? h.value : '';
      }
    }
    return '';
  }

  function notifySidebarTabMedia(tabId) {
    if (typeof tabId !== 'number' || tabId < 0) {
      return;
    }
    const items = tabMedia.get(tabId) || [];
    browser.runtime.sendMessage({
      type: 'tabMediaUpdated',
      tabId,
      items,
    }).catch(() => {});
  }

  function upsertTabMedia(tabId, item) {
    const existing = tabMedia.get(tabId) || [];
    const filtered = existing.filter((entry) => entry.url !== item.url);
    const next = [item].concat(filtered).slice(0, MAX_ITEMS_PER_TAB);
    tabMedia.set(tabId, next);
    updateBadge(tabId);
    notifySidebarTabMedia(tabId);
  }

  function getPageKey(url) {
    try {
      const parsed = new URL(url);
      return `${parsed.origin}${parsed.pathname}${parsed.search}`;
    } catch {
      return url || '';
    }
  }

  browser.browserAction.onClicked.addListener(() => {
    browser.sidebarAction.toggle();
  });

  function isScopedPreviewRequest(details) {
    if (!activePreview || Date.now() >= activePreview.expiresAt) {
      return false;
    }
    const initiator = details.originUrl || details.documentUrl || '';
    if (!initiator.startsWith(location.origin)) {
      return false;
    }
    const serverBase = MediaMatcher.normalizeServerUrl(currentSettings.serverUrl);
    if (details.url === serverBase || details.url.startsWith(`${serverBase}/`)) {
      return false;
    }
    return true;
  }

  browser.webRequest.onBeforeSendHeaders.addListener(
    (details) => {
      if (!isScopedPreviewRequest(details)) {
        return {};
      }
      return {
        requestHeaders: MediaMatcher.applyPreviewHeaders(details.requestHeaders, activePreview.headers),
      };
    },
    { urls: ['<all_urls>'] },
    ['blocking', 'requestHeaders']
  );

  browser.webRequest.onHeadersReceived.addListener(
    (details) => {
      if (!isScopedPreviewRequest(details)) {
        return {};
      }
      return {
        responseHeaders: MediaMatcher.applyPreviewCorsHeaders(details.responseHeaders, location.origin),
      };
    },
    { urls: ['<all_urls>'] },
    ['blocking', 'responseHeaders']
  );

  browser.webRequest.onBeforeSendHeaders.addListener(
    (details) => {
      if (details.tabId < 0) {
        return;
      }
      prunePendingRequests();
      pendingRequests.set(details.requestId, {
        url: details.url,
        tabId: details.tabId,
        headers: MediaMatcher.extractDownloadHeaders(details.requestHeaders),
        timestamp: Date.now(),
      });
    },
    { urls: ['<all_urls>'] },
    ['requestHeaders']
  );

  browser.webRequest.onHeadersReceived.addListener(
    (details) => {
      if (details.tabId < 0) {
        pendingRequests.delete(details.requestId);
        return;
      }

      const pending = pendingRequests.get(details.requestId);
      pendingRequests.delete(details.requestId);

      if (details.statusCode !== 200 && details.statusCode !== 206) {
        return;
      }

      const contentType = getHeaderValue(details.responseHeaders, 'content-type');
      const contentLength = getHeaderValue(details.responseHeaders, 'content-length');
      const classified = MediaMatcher.classifyMedia(
        details.url,
        contentType,
        contentLength,
        currentSettings.serverUrl
      );
      if (!classified) {
        return;
      }

      const headers = Object.assign({}, pending && pending.headers ? pending.headers : {});
      if (!headers.Referer) {
        const fallbackRef = details.originUrl || details.documentUrl || '';
        if (fallbackRef.startsWith('http://') || fallbackRef.startsWith('https://')) {
          headers.Referer = fallbackRef;
        }
      }
      if (!headers['User-Agent'] && typeof navigator !== 'undefined' && navigator.userAgent) {
        headers['User-Agent'] = navigator.userAgent;
      }
      const parsedLength = contentLength ? Number(contentLength) : null;
      const item = {
        url: details.url,
        kind: classified.kind,
        label: classified.label,
        ext: classified.ext,
        directDownloadable: classified.directDownloadable,
        previewable: classified.previewable,
        contentType: contentType.split(';', 1)[0].trim().toLowerCase(),
        contentLength: Number.isFinite(parsedLength) && parsedLength > 0 ? Math.floor(parsedLength) : null,
        headers,
        displayName: MediaMatcher.shortDisplayName(details.url),
        timestamp: Date.now(),
      };

      upsertTabMedia(details.tabId, item);
    },
    { urls: ['<all_urls>'] },
    ['responseHeaders']
  );

  browser.webRequest.onCompleted.addListener(
    (details) => {
      pendingRequests.delete(details.requestId);
    },
    { urls: ['<all_urls>'] }
  );

  browser.webRequest.onErrorOccurred.addListener(
    (details) => {
      pendingRequests.delete(details.requestId);
    },
    { urls: ['<all_urls>'] }
  );

  browser.tabs.onRemoved.addListener((tabId) => {
    tabMedia.delete(tabId);
    tabLastPageKey.delete(tabId);
  });

  browser.tabs.onUpdated.addListener((tabId, changeInfo) => {
    if (!changeInfo.url) {
      return;
    }
    const nextKey = getPageKey(changeInfo.url);
    const prevKey = tabLastPageKey.get(tabId);
    tabLastPageKey.set(tabId, nextKey);
    if (prevKey && prevKey !== nextKey) {
      tabMedia.delete(tabId);
      updateBadge(tabId);
      notifySidebarTabMedia(tabId);
    }
  });

  function connectionFailure(base, error, hasResponse) {
    if (error?.name === 'AbortError') {
      return { ok: false, code: 'TIMEOUT', error: '엔진 응답 시간이 초과되었습니다.' };
    }
    if (hasResponse) {
      return { ok: false, code: 'INVALID_RESPONSE', error: '엔진 응답을 읽을 수 없습니다.' };
    }
    return { ok: false, code: MediaMatcher.isLocalEngine(base) ? 'LOCAL_OFFLINE' : 'UNREACHABLE',
      error: '엔진에 연결할 수 없습니다.' };
  }

  async function checkEngineHealth(serverUrl, wake = false) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), HEALTH_TIMEOUT_MS);
    let hasResponse = false;
    try {
      const response = await engineFetch(base, `version${wake ? '?wake=1' : ''}`, {
        method: 'GET',
        cache: 'no-store',
        signal: controller.signal,
      });
      hasResponse = true;
      if (!response.ok) {
        return {
          ok: false,
          httpStatus: response.status,
          error: `HTTP ${response.status}`,
        };
      }
      const data = await response.json();
      if (data.login_required) {
        return { ...loginRequired(), httpStatus: 401 };
      }
      return {
        ok: true,
        version: data.version || '',
        ytdlp: data['yt-dlp'] || '',
      };
    } catch (err) {
      return connectionFailure(base, err, hasResponse);
    } finally {
      clearTimeout(timer);
    }
  }

  async function wakeLocalEngine(base) {
    let health = await checkEngineHealth(base, true);
    // An already reachable server handles the user's request itself. Only the
    // idempotent readiness probe is retried across an idle shutdown, never /add.
    if (health.ok || (health.httpStatus && health.httpStatus !== 503)) {
      return { ok: true };
    }
    for (let attempt = 0; attempt < 2; attempt++) {
      try {
        const result = await browser.runtime.sendNativeMessage('org.metube.engine', { action: 'start' });
        if (!result || !result.ok) {
          return { ok: false, error: result?.error || '로컬 엔진을 시작하지 못했습니다.' };
        }
      } catch {
        return { ok: false, error: '엔진이 꺼져 있습니다. Docker로 설치했다면 compose.yaml이 있는 폴더에서 docker compose up -d를 실행하세요.' };
      }
      health = await checkEngineHealth(base, true);
      if (health.ok) {
        return health;
      }
    }
    return health;
  }

  function prepareEngine(serverUrl) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    if (!MediaMatcher.isLocalEngine(base)) {
      return Promise.resolve({ ok: true });
    }
    if (!startingEngines.has(base)) {
      startingEngines.set(base, wakeLocalEngine(base).finally(() => startingEngines.delete(base)));
    }
    return startingEngines.get(base);
  }

  async function sendToEngine({ item, tabTitle, settings }) {
    const effectiveSettings = Object.assign({}, currentSettings, settings || {});
    const base = MediaMatcher.normalizeServerUrl(effectiveSettings.serverUrl);
    const payload = MediaMatcher.buildEngineAddPayload(item, effectiveSettings, tabTitle);
    const sentKey = `${base} ${payload.url}`;
    sentPayloads.delete(sentKey);
    sentPayloads.set(sentKey, payload);
    if (sentPayloads.size > MAX_SENT_PAYLOADS) {
      sentPayloads.delete(sentPayloads.keys().next().value);
    }
    return submitPayload(base, payload);
  }

  function retryEngineItem(serverUrl, url) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    let payload = sentPayloads.get(`${base} ${url}`);
    if (!payload) {
      const entry = lastCompleted?.base === base && lastCompleted.done.find((done) => done.url === url);
      payload = {
        url,
        download_type: entry?.download_type || 'video',
        quality: entry?.quality || 'best',
        format: entry?.format || 'any',
        custom_name_prefix: '',
      };
    }
    return submitPayload(base, payload);
  }

  async function submitPayload(base, payload) {
    const ready = await prepareEngine(base);
    if (!ready.ok) {
      return ready;
    }

    let response;
    try {
      response = await engineFetch(base, 'add', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
        },
        body: JSON.stringify(payload),
      });
    } catch (err) {
      return {
        ok: false,
        code: 'UNREACHABLE',
        error: err ? err.message : '엔진에 연결할 수 없습니다.',
      };
    }

    const rawText = await response.text();
    let parsed = null;
    try {
      parsed = JSON.parse(rawText);
    } catch {
      parsed = null;
    }

    if (response.status === 401) {
      return loginRequired();
    }

    if (response.status === 403) {
      return {
        ok: false,
        code: 'CORS_REFUSED',
        origin: location.origin,
        error: rawText || 'Cross-origin request refused',
      };
    }

    if (response.status === 400 && rawText.includes('ytdl_options_overrides are disabled')) {
      return {
        ok: false,
        code: 'OVERRIDES_DISABLED',
        error: rawText,
      };
    }

    if (!response.ok) {
      return {
        ok: false,
        code: 'HTTP_ERROR',
        error: (parsed && (parsed.msg || parsed.error)) || rawText || `HTTP ${response.status}`,
      };
    }

    if (parsed && parsed.status === 'error') {
      return {
        ok: false,
        code: 'ENGINE_ERROR',
        error: parsed.msg || '엔진에서 요청을 처리하지 못했습니다.',
      };
    }

    return {
      ok: true,
      data: parsed || { status: 'ok' },
    };
  }

  function buildSafeFilename(item, tabTitle) {
    const ext = (item && item.ext) ? item.ext : 'mp4';
    const prefix = MediaMatcher.sanitizeNamePrefix(tabTitle || '');
    const base = prefix || MediaMatcher.sanitizeNamePrefix(item.displayName || '') || `video_${Date.now()}`;
    if (base.toLowerCase().endsWith(`.${ext.toLowerCase()}`)) {
      return base;
    }
    return `${base}.${ext}`;
  }

  async function directDownload({ item, tabTitle }) {
    const filename = buildSafeFilename(item, tabTitle);
    const referer = item && item.headers && item.headers.Referer ? item.headers.Referer : '';
    const options = {
      url: item.url,
      filename,
    };

    if (referer) {
      options.headers = [{ name: 'Referer', value: referer }];
    }

    try {
      const downloadId = await browser.downloads.download(options);
      return { ok: true, downloadId };
    } catch (err) {
      if (options.headers) {
        try {
          delete options.headers;
          const downloadId = await browser.downloads.download(options);
          return { ok: true, downloadId };
        } catch (retryErr) {
          return {
            ok: false,
            error: retryErr ? retryErr.message : '직접 다운로드 실패',
          };
        }
      }
      return {
        ok: false,
        error: err ? err.message : '직접 다운로드 실패',
      };
    }
  }

  async function getEngineHistory(serverUrl) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), HEALTH_TIMEOUT_MS);
    let hasResponse = false;
    try {
      const response = await engineFetch(base, 'history', {
        method: 'GET',
        cache: 'no-store',
        signal: controller.signal,
      });
      hasResponse = true;
      if (response.status === 401) {
        return loginRequired();
      }
      if (!response.ok) {
        return {
          ok: false,
          error: `HTTP ${response.status}`,
        };
      }
      const data = await response.json();
      if (!Array.isArray(data?.done) || !Array.isArray(data.queue) ||
          (data.pending !== undefined && !Array.isArray(data.pending))) {
        throw new Error('Unexpected history response');
      }
      const done = data.done;
      lastCompleted = { base, done };
      return {
        ok: true,
        queue: data.queue,
        pending: data.pending || [],
        done,
      };
    } catch (err) {
      const failure = connectionFailure(base, err, hasResponse);
      return failure.code === 'LOCAL_OFFLINE'
        ? { ...failure, done: lastCompleted?.base === base ? lastCompleted.done : [] }
        : failure;
    } finally {
      clearTimeout(timer);
    }
  }

  async function postDownloadAction(serverUrl, endpoint, payload) {
    const base = MediaMatcher.normalizeServerUrl(serverUrl || currentSettings.serverUrl);
    const ready = await prepareEngine(base);
    if (!ready.ok) {
      return ready;
    }
    let response;
    let rawText;
    try {
      response = await engineFetch(base, endpoint, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
        },
        body: JSON.stringify(payload),
      });
      rawText = await response.text();
    } catch (err) {
      return {
        ok: false,
        code: 'UNREACHABLE',
        error: err ? err.message : '엔진에 연결할 수 없습니다.',
      };
    }

    let parsed = null;
    try {
      parsed = JSON.parse(rawText);
    } catch {
      parsed = null;
    }

    if (response.status === 401) {
      return loginRequired();
    }

    if (response.status === 403) {
      return {
        ok: false,
        code: 'CORS_REFUSED',
        origin: location.origin,
        error: rawText || 'Cross-origin request refused',
      };
    }

    if (!response.ok) {
      return {
        ok: false,
        error: (parsed && (parsed.msg || parsed.error)) || rawText || `HTTP ${response.status}`,
      };
    }

    if (parsed && parsed.status === 'error') {
      return {
        ok: false,
        error: parsed.msg || '엔진이 요청을 처리하지 못했습니다.',
      };
    }

    return parsed?.status === 'ok' ? { ok: true }
      : { ok: false, error: '엔진 응답을 읽을 수 없습니다.' };
  }

  browser.runtime.onMessage.addListener((message) => {
    if (!message || typeof message.type !== 'string') {
      return undefined;
    }

    switch (message.type) {
      case 'getTabMedia': {
        const items = tabMedia.get(message.tabId) || [];
        return Promise.resolve({
          items,
          origin: location.origin,
          settings: currentSettings,
        });
      }
      case 'clearTabMedia': {
        tabMedia.delete(message.tabId);
        updateBadge(message.tabId);
        notifySidebarTabMedia(message.tabId);
        return Promise.resolve({ ok: true });
      }
      case 'setPreviewHeaders': {
        activePreview = {
          url: message.url || '',
          headers: message.headers && typeof message.headers === 'object' ? message.headers : {},
          expiresAt: Date.now() + PREVIEW_TTL_MS,
        };
        return Promise.resolve({ ok: true });
      }
      case 'clearPreviewHeaders': {
        activePreview = null;
        return Promise.resolve({ ok: true });
      }
      case 'checkEngineHealth':
        return checkEngineHealth(message.serverUrl);
      case 'loginEngine':
        return loginEngine(message.serverUrl, message.password);
      case 'prepareEngine':
        return prepareEngine(message.serverUrl);
      case 'getEngineHistory':
        return getEngineHistory(message.serverUrl);
      case 'deleteEngineItem':
        return postDownloadAction(message.serverUrl, 'delete', {
          ids: [message.url], where: message.where === 'done' ? 'done' : 'queue', delete_files: false,
        });
      case 'pauseEngineItem':
        return postDownloadAction(message.serverUrl, 'pause', { id: message.url });
      case 'resumeEngineItem':
        return postDownloadAction(message.serverUrl, 'resume', { id: message.url });
      case 'retryEngineItem':
        return retryEngineItem(message.serverUrl, message.url);
      case 'sendToEngine':
        return sendToEngine(message);
      case 'directDownload':
        return directDownload(message);
      default:
        return undefined;
    }
  });
})();
