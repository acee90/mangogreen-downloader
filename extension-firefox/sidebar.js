(function () {
  'use strict';

  const THUMB_TIMEOUT_MS = 7000;
  const SEEK_TIMEOUT_MS = 1500;
  const MAX_THUMB_CACHE = 100;
  const MAX_THUMB_WIDTH = 320;
  const HISTORY_POLL_MS = 2000;
  const waitLabels = {
    queued: ['순서 대기', '자리가 나면 자동으로 시작합니다.'],
    pending: ['수동 시작 대기', '웹 화면에서 시작하세요.'],
    scheduled: ['방송 예정', '방송이 시작되면 받습니다.'],
  };

  const healthBadge = document.getElementById('healthBadge');
  const clearBtn = document.getElementById('clearBtn');
  const settingsBtn = document.getElementById('settingsBtn');
  const settingsDrawer = document.getElementById('settingsDrawer');
  const serverUrlInput = document.getElementById('serverUrlInput');
  const engineLoginForm = document.getElementById('engineLoginForm');
  const enginePasswordInput = document.getElementById('enginePasswordInput');
  const checkHealthBtn = document.getElementById('checkHealthBtn');
  const localEngineSettings = document.getElementById('localEngineSettings');
  const engineLimit = document.getElementById('engineLimit');
  const engineSettingsStatus = document.getElementById('engineSettingsStatus');
  const qualitySelect = document.getElementById('qualitySelect');
  const formatSelect = document.getElementById('formatSelect');
  const prefixCheckbox = document.getElementById('prefixCheckbox');
  const autoThumbnailsCheckbox = document.getElementById('autoThumbnailsCheckbox');
  const originInput = document.getElementById('originInput');
  const copyOriginBtn = document.getElementById('copyOriginBtn');
  const alertBox = document.getElementById('alertBox');
  const tabSnifferBtn = document.getElementById('tabSnifferBtn');
  const tabDownloadsBtn = document.getElementById('tabDownloadsBtn');
  const mediaList = document.getElementById('mediaList');
  const downloadsView = document.getElementById('downloadsView');
  const tabSummary = document.getElementById('tabSummary');
  const openEngineBtn = document.getElementById('openEngineBtn');

  let activeTab = null;
  let activeView = 'sniffer';
  let currentItems = [];
  let currentSettings = Object.assign({}, MediaMatcher.DEFAULT_SETTINGS);
  let extensionOrigin = location.origin;
  let historyPollTimer = null;
  let historyRequest = 0;
  let lastHistoryResponse = 0;
  let downloadListServer = null;
  let downloadNodes = new Map();
  const pendingDownloadActions = new Set();
  let engineSettingsRequest = 0;
  let lastEngineSettings = null;

  const thumbCache = new Map();
  const cardRefs = new Map();
  const thumbQueue = [];
  let activeThumbJob = null;
  let isProcessingQueue = false;
  let queueEpoch = 0;

  function showAlert(message, isInfo) {
    if (!message) {
      alertBox.classList.add('hidden');
      alertBox.textContent = '';
      return;
    }
    alertBox.textContent = message;
    alertBox.classList.toggle('info', Boolean(isInfo));
    alertBox.classList.remove('hidden');
  }

  function formatTime(ts) {
    if (!ts) {
      return '';
    }
    return new Date(ts).toTimeString().slice(0, 8);
  }

  function applySettingsToForm(settings) {
    const previousServer = currentSettings.serverUrl;
    currentSettings = Object.assign({}, MediaMatcher.DEFAULT_SETTINGS, settings || {});
    serverUrlInput.value = currentSettings.serverUrl;
    qualitySelect.value = currentSettings.quality;
    formatSelect.value = currentSettings.format;
    prefixCheckbox.checked = Boolean(currentSettings.usePageTitlePrefix);
    autoThumbnailsCheckbox.checked = currentSettings.autoThumbnails !== false;
    if (previousServer !== currentSettings.serverUrl) {
      updateEngineSettings();
    }
  }

  function showEngineSettings(settings) {
    const limits = new Set([1, 2, 3, 4, 5, settings.max_concurrent_downloads]);
    engineLimit.replaceChildren(...Array.from(limits, (value) => new Option(`${value}개`, String(value))));
    engineLimit.value = String(settings.max_concurrent_downloads);
  }

  async function updateEngineSettings(change) {
    const request = ++engineSettingsRequest;
    const visible = !settingsDrawer.classList.contains('hidden') && MediaMatcher.isLocalEngine(currentSettings.serverUrl);
    localEngineSettings.classList.toggle('hidden', !visible);
    if (!visible) return;
    localEngineSettings.disabled = true;
    engineSettingsStatus.textContent = '';
    try {
      const message = change ? { action: 'setSetting', ...change } : { action: 'getSettings' };
      const reply = await browser.runtime.sendNativeMessage('org.metube.engine', message);
      if (request !== engineSettingsRequest) return;
      if (!reply?.ok) throw new Error(reply?.error);
      lastEngineSettings = reply.settings;
      showEngineSettings(lastEngineSettings);
      localEngineSettings.disabled = false;
    } catch {
      if (request !== engineSettingsRequest) return;
      // Without the desktop helper, as with Docker, the engine's web page has these settings.
      if (!lastEngineSettings) {
        localEngineSettings.classList.add('hidden');
        return;
      }
      showEngineSettings(lastEngineSettings);
      localEngineSettings.disabled = false;
      engineSettingsStatus.textContent = change ? '설정을 저장하지 못했습니다. 웹 화면의 설정에서 바꿔 보세요.' : '설정을 불러오지 못했습니다.';
    }
  }

  async function saveSettingsFromForm() {
    const next = {
      serverUrl: MediaMatcher.normalizeServerUrl(serverUrlInput.value),
      quality: qualitySelect.value || 'best',
      format: formatSelect.value || 'any',
      usePageTitlePrefix: prefixCheckbox.checked,
      autoThumbnails: autoThumbnailsCheckbox.checked,
    };
    currentSettings = next;
    await browser.storage.local.set(next);
  }

  function showHealth(res) {
    engineLoginForm.classList.toggle('hidden', res?.code !== 'LOGIN_REQUIRED');
    if (res && res.ok) {
      if (!res.ytdlp && healthBadge.classList.contains('ok')) {
        return;
      }
      healthBadge.className = 'health-badge ok';
      healthBadge.textContent = '연결됨';
      healthBadge.title = res.ytdlp ? `yt-dlp ${res.ytdlp}` : '';
      return;
    }
    healthBadge.title = '';
    if (res?.code === 'LOCAL_OFFLINE') {
      healthBadge.className = 'health-badge';
      healthBadge.textContent = '요청 대기';
      return;
    }
    if (res?.code === 'LOGIN_REQUIRED') {
      healthBadge.className = 'health-badge';
      healthBadge.textContent = '로그인 필요';
      return;
    }
    healthBadge.className = 'health-badge err';
    healthBadge.textContent = res?.code === 'TIMEOUT' ? '응답 시간 초과' : '미연결';
  }

  async function refreshHealth() {
    healthBadge.className = 'health-badge';
    healthBadge.textContent = '확인 중…';
    healthBadge.title = '';
    const serverUrl = currentSettings.serverUrl;
    const res = await browser.runtime.sendMessage({ type: 'checkEngineHealth', serverUrl });
    if (serverUrl === currentSettings.serverUrl) {
      showHealth(res);
    }
    return Boolean(res && res.ok);
  }

  function buildErrorMessage(res) {
    if (!res) {
      return '알 수 없는 오류가 발생했습니다.';
    }
    if (res.code === 'CORS_REFUSED') {
      const origin = res.origin || extensionOrigin;
      return `엔진이 이 확장의 요청을 차단했습니다. 엔진의 CORS_ALLOWED_ORIGINS에 ${origin}을 추가한 뒤 엔진을 다시 시작하세요.`;
    }
    if (res.code === 'OVERRIDES_DISABLED') {
      return '엔진에서 헤더 전달이 비활성화되어 있습니다. ALLOW_YTDL_OPTIONS_OVERRIDES=true 로 실행하세요.';
    }
    if (res.code === 'UNREACHABLE') {
      return `엔진(${currentSettings.serverUrl})에 연결할 수 없습니다.`;
    }
    return res.error || '요청을 처리하지 못했습니다.';
  }

  function setThumbCache(url, entry) {
    if (thumbCache.has(url)) {
      thumbCache.delete(url);
    }
    thumbCache.set(url, entry);
    while (thumbCache.size > MAX_THUMB_CACHE) {
      const oldestKey = thumbCache.keys().next().value;
      thumbCache.delete(oldestKey);
    }
  }

  function cancelThumbnailWork() {
    queueEpoch += 1;
    thumbQueue.length = 0;
    if (activeThumbJob && typeof activeThumbJob.abort === 'function') {
      activeThumbJob.abort();
    }
    activeThumbJob = null;
  }

  function renderThumbnailSlot(item, refs) {
    if (!refs) {
      return;
    }
    const { thumbBox, durationOverlay, resPill } = refs;
    const cached = thumbCache.get(item.url);

    thumbBox.classList.remove('is-loading');
    const removable = Array.from(thumbBox.children).filter(
      (child) => !child.classList.contains('thumb-type-overlay') && !child.classList.contains('thumb-duration-overlay')
    );
    for (const child of removable) {
      child.remove();
    }

    if (item.kind === 'audio' || item.kind === 'dash') {
      const placeholder = document.createElement('div');
      placeholder.className = 'thumb-placeholder';
      const icon = document.createElement('span');
      icon.className = 'thumb-icon';
      icon.textContent = item.kind === 'audio' ? '♪' : '▤';
      const label = document.createElement('span');
      label.textContent = item.kind === 'audio' ? '오디오 스트림' : 'DASH 스트림';
      placeholder.appendChild(icon);
      placeholder.appendChild(label);
      thumbBox.appendChild(placeholder);
      durationOverlay.classList.add('hidden');
      resPill.classList.add('hidden');
      return;
    }

    if (cached && cached.status === 'ready' && cached.dataUrl) {
      const img = document.createElement('img');
      img.className = 'thumb-img';
      img.src = cached.dataUrl;
      img.alt = item.displayName || '';
      thumbBox.insertBefore(img, thumbBox.firstChild);

      const durText = MediaMatcher.formatDuration(cached.duration);
      if (durText) {
        durationOverlay.textContent = durText;
        durationOverlay.classList.remove('hidden');
      } else {
        durationOverlay.classList.add('hidden');
      }

      if (cached.resolution) {
        resPill.textContent = cached.resolution;
        resPill.classList.remove('hidden');
      } else {
        resPill.classList.add('hidden');
      }
      return;
    }

    durationOverlay.classList.add('hidden');
    if (cached && cached.resolution) {
      resPill.textContent = cached.resolution;
      resPill.classList.remove('hidden');
    } else {
      resPill.classList.add('hidden');
    }

    const placeholder = document.createElement('div');
    placeholder.className = 'thumb-placeholder';

    if (cached && cached.status === 'loading') {
      thumbBox.classList.add('is-loading');
      const text = document.createElement('span');
      text.textContent = '썸네일 추출 중…';
      placeholder.appendChild(text);
    } else if (cached && cached.status === 'error') {
      const text = document.createElement('span');
      text.textContent = '추출 실패';
      const retryBtn = document.createElement('button');
      retryBtn.type = 'button';
      retryBtn.className = 'thumb-retry-btn';
      retryBtn.textContent = '↻ 재시도';
      retryBtn.addEventListener('click', () => {
        enqueueThumbnail(item, true);
      });
      placeholder.appendChild(text);
      placeholder.appendChild(retryBtn);
    } else {
      const text = document.createElement('span');
      text.textContent = currentSettings.autoThumbnails ? '대기 중…' : '자동 추출 꺼짐';
      const loadBtn = document.createElement('button');
      loadBtn.type = 'button';
      loadBtn.className = 'thumb-retry-btn';
      loadBtn.textContent = '↻ 추출';
      loadBtn.addEventListener('click', () => {
        enqueueThumbnail(item, true);
      });
      placeholder.appendChild(text);
      if (!currentSettings.autoThumbnails) {
        placeholder.appendChild(loadBtn);
      }
    }

    thumbBox.appendChild(placeholder);
  }

  function updateCardThumbnail(url) {
    const refs = cardRefs.get(url);
    if (!refs) {
      return;
    }
    renderThumbnailSlot(refs.item, refs);
  }

  function captureVideoFrame(video) {
    const vw = video.videoWidth || 0;
    const vh = video.videoHeight || 0;
    if (vw <= 0 || vh <= 0) {
      throw new Error('유효한 비디오 프레임이 없습니다.');
    }
    const scale = vw > MAX_THUMB_WIDTH ? MAX_THUMB_WIDTH / vw : 1;
    const width = Math.max(1, Math.round(vw * scale));
    const height = Math.max(1, Math.round(vh * scale));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(video, 0, 0, width, height);
    return {
      dataUrl: canvas.toDataURL('image/jpeg', 0.72),
      vw,
      vh,
    };
  }

  function extractThumbnailForItem(item, epoch) {
    return new Promise((resolve, reject) => {
      if (epoch !== queueEpoch) {
        reject(new Error('cancelled'));
        return;
      }

      const video = document.createElement('video');
      video.muted = true;
      video.playsInline = true;
      video.preload = 'auto';

      let hls = null;
      let settled = false;
      let overallTimer = null;
      let seekTimer = null;
      let maxHlsHeight = 0;

      function cleanup() {
        clearTimeout(overallTimer);
        clearTimeout(seekTimer);
        video.onloadedmetadata = null;
        video.onloadeddata = null;
        video.onseeked = null;
        video.onerror = null;
        if (hls) {
          try {
            hls.destroy();
          } catch {
            // ignore
          }
          hls = null;
        }
        try {
          video.pause();
          video.removeAttribute('src');
          video.load();
        } catch {
          // ignore
        }
      }

      function finishOk() {
        if (settled) {
          return;
        }
        try {
          const frame = captureVideoFrame(video);
          const resolution = maxHlsHeight > 0
            ? `${maxHlsHeight}p`
            : `${frame.vw}×${frame.vh}`;
          const duration = Number.isFinite(video.duration) && video.duration > 0
            ? video.duration
            : null;
          settled = true;
          cleanup();
          resolve({
            dataUrl: frame.dataUrl,
            resolution,
            duration,
          });
        } catch (err) {
          finishErr(err);
        }
      }

      function finishErr(err) {
        if (settled) {
          return;
        }
        settled = true;
        cleanup();
        reject(err instanceof Error ? err : new Error(String(err || 'thumbnail failed')));
      }

      activeThumbJob = {
        abort: () => finishErr(new Error('cancelled')),
      };

      overallTimer = setTimeout(() => {
        finishErr(new Error('timeout'));
      }, THUMB_TIMEOUT_MS);

      function attemptSeekOrCapture() {
        if (settled || epoch !== queueEpoch) {
          return;
        }
        const dur = video.duration;
        if (Number.isFinite(dur) && dur > 2) {
          const target = Math.min(2, dur * 0.1);
          if (target > 0.1 && Math.abs(video.currentTime - target) > 0.1) {
            video.onseeked = () => {
              clearTimeout(seekTimer);
              finishOk();
            };
            seekTimer = setTimeout(() => {
              if (video.readyState >= 2) {
                finishOk();
              }
            }, SEEK_TIMEOUT_MS);
            try {
              video.currentTime = target;
              return;
            } catch {
              clearTimeout(seekTimer);
            }
          }
        }
        if (video.readyState >= 2) {
          finishOk();
        }
      }

      video.onloadeddata = () => {
        attemptSeekOrCapture();
      };

      video.onerror = () => {
        finishErr(new Error('video load error'));
      };

      if (item.kind === 'hls') {
        if (typeof Hls === 'undefined' || !Hls.isSupported()) {
          finishErr(new Error('HLS not supported'));
          return;
        }
        hls = new Hls({
          enableWorker: false,
          lowLatencyMode: false,
          startLevel: 0,
          maxBufferLength: 2,
          maxMaxBufferLength: 4,
        });
        hls.on(Hls.Events.MANIFEST_PARSED, (_evt, data) => {
          if (data && Array.isArray(data.levels)) {
            for (const lvl of data.levels) {
              if (lvl && typeof lvl.height === 'number' && lvl.height > maxHlsHeight) {
                maxHlsHeight = lvl.height;
              }
            }
          }
        });
        hls.on(Hls.Events.ERROR, (_evt, data) => {
          if (data && data.fatal) {
            finishErr(new Error(data.details || 'hls fatal error'));
          }
        });
        hls.attachMedia(video);
        hls.loadSource(item.url);
      } else {
        video.crossOrigin = 'anonymous';
        video.src = item.url;
      }
    });
  }

  async function processThumbnailQueue() {
    if (isProcessingQueue) {
      return;
    }
    isProcessingQueue = true;

    try {
      while (thumbQueue.length > 0) {
        const job = thumbQueue.shift();
        if (!job || job.epoch !== queueEpoch) {
          continue;
        }
        const { item, epoch } = job;

        setThumbCache(item.url, { status: 'loading' });
        updateCardThumbnail(item.url);

        try {
          await browser.runtime.sendMessage({
            type: 'setPreviewHeaders',
            url: item.url,
            headers: item.headers || {},
          });
          const result = await extractThumbnailForItem(item, epoch);
          if (epoch === queueEpoch) {
            setThumbCache(item.url, {
              status: 'ready',
              dataUrl: result.dataUrl,
              resolution: result.resolution,
              duration: result.duration,
            });
            updateCardThumbnail(item.url);
          }
        } catch (err) {
          if (epoch === queueEpoch && (!err || err.message !== 'cancelled')) {
            setThumbCache(item.url, { status: 'error' });
            updateCardThumbnail(item.url);
          }
        } finally {
          activeThumbJob = null;
          await browser.runtime.sendMessage({ type: 'clearPreviewHeaders' }).catch(() => {});
        }
      }
    } finally {
      isProcessingQueue = false;
      activeThumbJob = null;
    }
  }

  function enqueueThumbnail(item, force) {
    if (!item || (item.kind !== 'hls' && item.kind !== 'video')) {
      return;
    }
    if (!force && !currentSettings.autoThumbnails) {
      return;
    }
    const existing = thumbCache.get(item.url);
    if (!force && existing && (existing.status === 'ready' || existing.status === 'loading')) {
      return;
    }
    if (thumbQueue.some((q) => q.item.url === item.url && q.epoch === queueEpoch)) {
      return;
    }
    if (force) {
      thumbCache.delete(item.url);
    }
    thumbQueue.push({ item, epoch: queueEpoch });
    processThumbnailQueue();
  }

  function renderEmptyState() {
    cardRefs.clear();
    mediaList.textContent = '';
    const empty = document.createElement('div');
    empty.className = 'empty-state';
    const line1 = document.createElement('div');
    line1.textContent = '이 탭에서 아직 감지된 영상/오디오 스트림이 없습니다.';
    const line2 = document.createElement('div');
    line2.textContent = '페이지에서 동영상을 재생(▶)하면 썸네일과 함께 자동으로 목록에 나타납니다.';
    empty.appendChild(line1);
    empty.appendChild(line2);
    mediaList.appendChild(empty);
  }

  function renderMediaList(items) {
    currentItems = Array.isArray(items) ? items : [];
    cardRefs.clear();
    mediaList.textContent = '';
    tabSnifferBtn.textContent = `감지된 영상 (${currentItems.length})`;
    tabSummary.textContent = `감지된 항목 ${currentItems.length}개`;

    if (!currentItems.length) {
      renderEmptyState();
      return;
    }

    for (const item of currentItems) {
      const card = document.createElement('div');
      card.className = 'media-card';

      const mainRow = document.createElement('div');
      mainRow.className = 'card-main';

      const thumbBox = document.createElement('div');
      thumbBox.className = 'thumb-box';

      const typeOverlay = document.createElement('span');
      typeOverlay.className = `thumb-type-overlay kind-${item.kind}`;
      typeOverlay.textContent = item.label || item.kind.toUpperCase();

      const durationOverlay = document.createElement('span');
      durationOverlay.className = 'thumb-duration-overlay hidden';

      thumbBox.appendChild(typeOverlay);
      thumbBox.appendChild(durationOverlay);

      const infoCol = document.createElement('div');
      infoCol.className = 'card-info';

      const nameEl = document.createElement('div');
      nameEl.className = 'media-name';
      nameEl.textContent = item.displayName || item.url;
      nameEl.title = nameEl.textContent;

      const urlEl = document.createElement('div');
      urlEl.className = 'media-url';
      urlEl.textContent = item.url;
      urlEl.title = item.url;

      const metaRow = document.createElement('div');
      metaRow.className = 'media-meta-row';

      const resPill = document.createElement('span');
      resPill.className = 'pill resolution hidden';
      metaRow.appendChild(resPill);

      const sizeText = MediaMatcher.formatBytes(item.contentLength);
      if (sizeText) {
        const sizePill = document.createElement('span');
        sizePill.className = 'pill';
        sizePill.textContent = sizeText;
        metaRow.appendChild(sizePill);
      }

      if (item.headers) {
        if (item.headers.Referer) {
          const refPill = document.createElement('span');
          refPill.className = 'pill';
          refPill.textContent = 'Referer';
          metaRow.appendChild(refPill);
        }
        if (item.headers.Cookie) {
          const cookiePill = document.createElement('span');
          cookiePill.className = 'pill';
          cookiePill.textContent = 'Cookie';
          metaRow.appendChild(cookiePill);
        }
        if (item.headers.Authorization) {
          const authPill = document.createElement('span');
          authPill.className = 'pill';
          authPill.textContent = 'Auth';
          metaRow.appendChild(authPill);
        }
      }

      const timeEl = document.createElement('span');
      timeEl.className = 'time-text';
      timeEl.textContent = formatTime(item.timestamp);
      metaRow.appendChild(timeEl);

      infoCol.appendChild(nameEl);
      infoCol.appendChild(urlEl);
      infoCol.appendChild(metaRow);

      mainRow.appendChild(thumbBox);
      mainRow.appendChild(infoCol);

      const actions = document.createElement('div');
      actions.className = 'media-actions';

      const statusEl = document.createElement('div');
      statusEl.className = 'item-status hidden';

      const engineBtn = document.createElement('button');
      engineBtn.type = 'button';
      engineBtn.className = 'btn btn-primary';
      engineBtn.textContent = 'MangoGreen으로 받기';
      engineBtn.addEventListener('click', async () => {
        engineBtn.disabled = true;
        engineBtn.textContent = '전송 중…';
        statusEl.className = 'item-status hidden';
        showAlert('');

        const res = await browser.runtime.sendMessage({
          type: 'sendToEngine',
          item,
          tabTitle: activeTab ? activeTab.title : '',
          settings: currentSettings,
        });

        engineBtn.disabled = false;
        engineBtn.textContent = 'MangoGreen으로 받기';

        if (res && res.ok) {
          statusEl.textContent = '백그라운드 큐에 추가되었습니다 ✓';
          statusEl.className = 'item-status ok';
          refreshDownloads();
        } else {
          const msg = buildErrorMessage(res);
          statusEl.textContent = '전송 실패';
          statusEl.className = 'item-status err';
          showAlert(msg, false);
        }
      });

      const directBtn = document.createElement('button');
      directBtn.type = 'button';
      directBtn.className = 'btn btn-secondary';
      directBtn.textContent = '직접 받기';
      if (!item.directDownloadable) {
        directBtn.disabled = true;
        directBtn.title = 'HLS(.m3u8)/DASH(.mpd) 스트림은 MangoGreen으로 받기를 사용하세요.';
      } else {
        directBtn.addEventListener('click', async () => {
          directBtn.disabled = true;
          const res = await browser.runtime.sendMessage({
            type: 'directDownload',
            item,
            tabTitle: activeTab ? activeTab.title : '',
          });
          directBtn.disabled = false;
          if (res && res.ok) {
            statusEl.textContent = '브라우저 다운로드 시작됨 ✓';
            statusEl.className = 'item-status ok';
          } else {
            statusEl.textContent = (res && res.error) || '직접 다운로드 실패';
            statusEl.className = 'item-status err';
          }
        });
      }

      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'btn btn-secondary';
      copyBtn.textContent = '복사';
      copyBtn.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(item.url);
          const prev = copyBtn.textContent;
          copyBtn.textContent = '복사됨';
          setTimeout(() => {
            copyBtn.textContent = prev;
          }, 1200);
        } catch {
          showAlert('클립보드 복사에 실패했습니다.', false);
        }
      });

      actions.appendChild(engineBtn);
      actions.appendChild(directBtn);
      actions.appendChild(copyBtn);

      card.appendChild(mainRow);
      card.appendChild(actions);
      card.appendChild(statusEl);
      mediaList.appendChild(card);

      const refs = { item, thumbBox, durationOverlay, resPill };
      cardRefs.set(item.url, refs);
      renderThumbnailSlot(item, refs);
      enqueueThumbnail(item, false);
    }
  }

  function setActiveView(view) {
    activeView = view === 'downloads' ? 'downloads' : 'sniffer';
    const isDownloads = activeView === 'downloads';
    tabSnifferBtn.classList.toggle('active', !isDownloads);
    tabDownloadsBtn.classList.toggle('active', isDownloads);
    tabSnifferBtn.setAttribute('aria-pressed', String(!isDownloads));
    tabDownloadsBtn.setAttribute('aria-pressed', String(isDownloads));
    mediaList.classList.toggle('hidden', isDownloads);
    downloadsView.classList.toggle('hidden', !isDownloads);
    clearBtn.classList.toggle('hidden', isDownloads);
    if (isDownloads) {
      refreshDownloads();
    }
  }

  function mapQueueStatusLabel(status) {
    switch (status) {
      case 'downloading':
        return { text: '다운로드 중', cls: 'downloading' };
      case 'postprocessing':
        return { text: '후처리 중', cls: 'downloading' };
      case 'extracting':
        return { text: '페이지 분석 중', cls: 'downloading' };
      case 'preparing':
        return { text: '준비 중', cls: 'downloading' };
      case 'paused':
        return { text: '일시정지', cls: '' };
      case 'finished':
        return { text: '마무리 중', cls: 'downloading' };
      case 'error':
        return { text: '오류', cls: 'error' };
      default:
        return { text: status || '진행 중', cls: 'downloading' };
    }
  }

  function downloadElement(tag, className) {
    const element = document.createElement(tag);
    element.className = className;
    return element;
  }

  function updateText(element, value) {
    if (element.textContent !== value) {
      element.textContent = value;
    }
  }

  function createDownloadActionButton(label, action) {
    const button = downloadElement('button', 'btn btn-secondary');
    button.type = 'button';
    button.textContent = label;
    button.addEventListener('click', action);
    return button;
  }

  function createDownloadCard(url, where, serverUrl) {
    const card = downloadElement('div', 'dl-card');
    const header = downloadElement('div', 'dl-header');
    const title = downloadElement('div', 'dl-title');
    const pill = downloadElement('span', 'dl-status-pill');
    header.append(title, pill);
    const track = downloadElement('div', 'progress-track');
    const fill = downloadElement('div', 'progress-fill');
    track.append(fill);
    const error = downloadElement('div', 'dl-error-text');
    const footer = downloadElement('div', 'dl-footer');
    const stats = downloadElement('span', 'dl-stats');
    const actions = downloadElement('div', 'dl-actions');
    const actionKey = JSON.stringify([serverUrl, where, url]);

    async function runAction(type, button, busyLabel) {
      if (currentSettings.serverUrl !== serverUrl || pendingDownloadActions.has(actionKey)) {
        return;
      }
      pendingDownloadActions.add(actionKey);
      const label = button.textContent;
      button.textContent = busyLabel;
      showAlert('');
      setBusy();
      try {
        const res = await browser.runtime.sendMessage({ type, url, where, serverUrl });
        if (currentSettings.serverUrl === serverUrl && !res?.ok) {
          showAlert(buildErrorMessage(res), false);
        }
      } catch {
        if (currentSettings.serverUrl === serverUrl) {
          showAlert('요청을 완료하지 못했습니다.', false);
        }
      }
      try {
        if (currentSettings.serverUrl === serverUrl) await refreshDownloads();
      } finally {
        pendingDownloadActions.delete(actionKey);
        button.textContent = label;
        if (currentEntry) downloadNodes.get(JSON.stringify([where, url]))?.updatePause(currentEntry);
        downloadNodes.get(JSON.stringify([where, url]))?.setBusy();
      }
    }

    const remove = createDownloadActionButton(where === 'done' ? '목록 지우기' : '취소',
      () => runAction('deleteEngineItem', remove, '처리 중…'));
    const retry = createDownloadActionButton('다시 받기',
      () => runAction('retryEngineItem', retry, '요청 중…'));
    const pause = createDownloadActionButton('일시정지', () => {
      const paused = currentEntry?.status === 'paused';
      return runAction(paused ? 'resumeEngineItem' : 'pauseEngineItem', pause, '처리 중…');
    });
    let currentEntry = null;
    const copyErr = createDownloadActionButton('에러 복사', async () => {
      if (!currentEntry) return;
      const report = [
        '[MangoGreen Downloader Error Report]',
        `Title: ${currentEntry.title || currentEntry.filename || '-'}`,
        `URL: ${currentEntry.url || '-'}`,
        `Status: ${currentEntry.status || 'error'}`,
        `Options: type=${currentEntry.download_type || '-'}, quality=${currentEntry.quality || '-'}, format=${currentEntry.format || '-'}`,
        `Error: ${currentEntry.error || currentEntry.msg || 'unknown error'}`,
        'Help: docs/ai-agent.md in the MangoGreen Downloader folder',
      ].join('\n');
      try {
        await navigator.clipboard.writeText(report);
        copyErr.textContent = '복사됨 ✓';
        setTimeout(() => {
          copyErr.textContent = '에러 복사';
        }, 1500);
      } catch {
        showAlert('클립보드 복사에 실패했습니다.', false);
      }
    });
    actions.append(copyErr, retry, pause, remove);
    footer.append(stats, actions);
    card.append(header, track, error, footer);

    function setBusy() {
      const state = String(pendingDownloadActions.has(actionKey));
      retry.setAttribute('aria-disabled', state);
      pause.setAttribute('aria-disabled', state);
      remove.setAttribute('aria-disabled', state);
    }

    return {
      node: card,
      title,
      pill,
      track,
      fill,
      error,
      stats,
      retry,
      pause,
      updatePause(entry) {
        // While an action runs, the button shows that.
        if (!pendingDownloadActions.has(actionKey)) {
          updateText(pause, entry.status === 'paused' ? '재개' : '일시정지');
        }
      },
      copyErr,
      setEntry(entry) { currentEntry = entry; },
      setBusy,
    };
  }

  function updateDownloadCard(card, entry, group) {
    const done = group === 'done';
    const waiting = group === 'waiting';
    const title = (done ? entry.filename || entry.title : entry.title || entry.filename) || entry.url;
    updateText(card.title, title);
    card.title.title = title;

    const failed = entry.status === 'error';
    const isError = failed || Boolean(entry.error);
    let status;
    let detail;
    if (done) {
      status = isError ? {text: '오류', cls: 'error'} : {text: '완료', cls: 'done'};
      detail = MediaMatcher.formatBytes(entry.size) || (isError ? '실패' : '저장 완료');
    } else if (waiting) {
      const [text, hint] = waitLabels[entry.status];
      status = { text, cls: '' };
      detail = hint;
    } else {
      status = mapQueueStatusLabel(entry.status);
      const pct = Number.isFinite(entry.percent) ? Math.min(100, Math.max(0, entry.percent)) : 0;
      card.fill.style.width = pct + '%';
      const eta = MediaMatcher.formatDuration(entry.eta);
      detail = [MediaMatcher.formatPercent(entry.percent), MediaMatcher.formatSpeed(entry.speed),
        eta && '남은 시간 ' + eta].filter(Boolean).join(' · ') || entry.msg || '대기 중…';
    }
    card.pill.className = 'dl-status-pill ' + status.cls;
    updateText(card.pill, status.text);
    card.track.classList.toggle('hidden', done || waiting);
    const message = done && isError ? entry.error || entry.msg || '' : '';
    card.setEntry(entry);
    card.error.classList.toggle('hidden', !message);
    updateText(card.error, message);
    updateText(card.stats, detail);
    card.retry.classList.toggle('hidden', !done || !failed);
    card.copyErr.classList.toggle('hidden', !done || !isError);
    card.pause.classList.toggle('hidden', done || waiting || entry.status === 'postprocessing');
    card.updatePause(entry);
    card.setBusy();
  }

  function renderDownloadsView(res, serverUrl) {
    if (downloadListServer !== serverUrl) {
      downloadListServer = serverUrl;
      downloadNodes.clear();
    }
    const focused = downloadsView.contains(document.activeElement) ? document.activeElement : null;
    const next = new Map();
    function addText(key, className, text) {
      const item = downloadNodes.get(key) || { node: downloadElement('div', className) };
      updateText(item.node, text);
      next.set(key, item);
    }

    function addGroup(group, heading, entries) {
      if (!entries.length) {
        return;
      }
      addText(group, 'dl-section-title', heading + ' (' + entries.length + ')');
      const where = group === 'done' ? 'done' : 'queue';
      for (const entry of entries) {
        const key = JSON.stringify([where, entry.url]);
        const card = downloadNodes.get(key) || createDownloadCard(entry.url, where, serverUrl);
        updateDownloadCard(card, entry, group);
        next.set(key, card);
      }
    }

    const offline = res?.code === 'LOCAL_OFFLINE';
    if (!res?.ok && !offline) {
      tabDownloadsBtn.textContent = '다운로드 현황 (-)';
      addText('notice', 'empty-state', buildErrorMessage(res));
    } else {
      const { running, waiting } = MediaMatcher.groupDownloads(res.queue || [], res.pending || []);
      const activeUrls = new Set([...running, ...waiting].map(entry => entry.url));
      // A retry uses the same URL. Keep its failed record until the server writes the new result.
      const done = (res.done || []).filter(entry => entry.status !== 'error' || !activeUrls.has(entry.url));
      const count = running.length || waiting.length
        ? `진행 ${running.length} · 대기 ${waiting.length}`
        : String(done.length);
      tabDownloadsBtn.textContent = offline ? '다운로드 현황' : `다운로드 현황 (${count})`;
      if (offline) {
        addText('notice', 'empty-state', '엔진이 꺼져 있습니다. 엔진을 켜면 다운로드 현황이 나옵니다.');
        const load = downloadNodes.get('load') || {
          node: createDownloadActionButton('완료 기록 불러오기', async () => {
            if (await prepareEngine()) {
              await refreshDownloads();
            }
          }),
        };
        next.set('load', load);
      } else if (!running.length && !waiting.length && !done.length) {
        addText('notice', 'empty-state', '진행 중이거나 완료된 다운로드가 없습니다.');
      }
      addGroup('running', '진행 중', running);
      addGroup('waiting', '대기열', waiting);
      addGroup('done', offline ? '마지막으로 확인한 기록' : '완료 / 오류', done);
    }

    const kept = new Set(Array.from(next.values(), item => item.node));
    for (const child of Array.from(downloadsView.children)) {
      if (!kept.has(child)) {
        child.remove();
      }
    }
    let cursor = downloadsView.firstElementChild;
    for (const { node } of next.values()) {
      if (node === cursor) {
        cursor = cursor.nextElementSibling;
      } else {
        downloadsView.insertBefore(node, cursor);
      }
    }
    downloadNodes = next;
    if (focused) {
      const target = focused.isConnected && !focused.classList.contains('hidden') ? focused : tabDownloadsBtn;
      if (document.activeElement === document.body || (document.activeElement === focused && target !== focused)) {
        target.focus({ preventScroll: true });
      }
    }
  }

  async function refreshDownloads() {
    const serverUrl = currentSettings.serverUrl;
    const request = ++historyRequest;
    let res;
    try {
      res = await browser.runtime.sendMessage({ type: 'getEngineHistory', serverUrl });
    } catch {
      res = { ok: false, code: 'UNREACHABLE' };
    }
    if (serverUrl !== currentSettings.serverUrl || request < lastHistoryResponse) {
      return;
    }
    lastHistoryResponse = request;
    showHealth(res);
    renderDownloadsView(res, serverUrl);
  }

  async function prepareEngine() {
    const serverUrl = currentSettings.serverUrl;
    const res = await browser.runtime.sendMessage({ type: 'prepareEngine', serverUrl });
    if (serverUrl !== currentSettings.serverUrl) {
      return false;
    }
    if (!res?.ok) {
      showAlert(buildErrorMessage(res), false);
      return false;
    }
    return true;
  }

  async function loadTabState(tab) {
    activeTab = tab || null;
    if (!activeTab) {
      renderMediaList([]);
      return;
    }

    const state = await browser.runtime.sendMessage({
      type: 'getTabMedia',
      tabId: activeTab.id,
    });

    if (state) {
      extensionOrigin = state.origin || location.origin;
      originInput.value = extensionOrigin;
      applySettingsToForm(state.settings);
      renderMediaList(state.items || []);
    } else {
      originInput.value = extensionOrigin;
      renderMediaList([]);
    }
  }

  async function init() {
    const tabs = await browser.tabs.query({ active: true, currentWindow: true });
    await loadTabState(tabs[0] || null);
    let ok = await refreshHealth();
    if (!ok) {
      const started = await browser.runtime.sendMessage({
        type: 'prepareEngine',
        serverUrl: currentSettings.serverUrl,
      }).catch(() => null);
      if (started && started.ok) {
        ok = await refreshHealth();
      }
    }
    await refreshDownloads();
    historyPollTimer = setInterval(refreshDownloads, HISTORY_POLL_MS);
  }

  browser.tabs.onActivated.addListener(async (activeInfo) => {
    cancelThumbnailWork();
    showAlert('');
    try {
      const tab = await browser.tabs.get(activeInfo.tabId);
      await loadTabState(tab);
    } catch {
      await loadTabState(null);
    }
  });

  browser.tabs.onUpdated.addListener(async (tabId, changeInfo, tab) => {
    if (!activeTab || tabId !== activeTab.id) {
      return;
    }
    if (changeInfo.title) {
      activeTab = tab;
    }
    if (changeInfo.url) {
      activeTab = tab;
      cancelThumbnailWork();
      await loadTabState(tab);
    }
  });

  browser.runtime.onMessage.addListener((message) => {
    if (!message || message.type !== 'tabMediaUpdated') {
      return;
    }
    if (!activeTab || message.tabId !== activeTab.id) {
      return;
    }
    renderMediaList(message.items || []);
  });

  tabSnifferBtn.addEventListener('click', () => {
    setActiveView('sniffer');
  });

  tabDownloadsBtn.addEventListener('click', () => {
    setActiveView('downloads');
  });

  settingsBtn.addEventListener('click', () => {
    const closed = settingsDrawer.classList.toggle('hidden');
    settingsBtn.setAttribute('aria-expanded', String(!closed));
    updateEngineSettings();
  });
  engineLimit.addEventListener('change', () => {
    updateEngineSettings({ key: 'max_concurrent_downloads', value: Number(engineLimit.value) });
  });

  clearBtn.addEventListener('click', async () => {
    if (!activeTab) {
      return;
    }
    cancelThumbnailWork();
    await browser.runtime.sendMessage({
      type: 'clearTabMedia',
      tabId: activeTab.id,
    });
    renderMediaList([]);
    showAlert('');
  });

  checkHealthBtn.addEventListener('click', async () => {
    await saveSettingsFromForm();
    if (!await prepareEngine()) {
      return;
    }
    const ok = await refreshHealth();
    if (ok) {
      showAlert('엔진 연결에 성공했습니다.', true);
    } else if (!engineLoginForm.classList.contains('hidden')) {
      enginePasswordInput.focus();
    } else {
      showAlert(`엔진(${currentSettings.serverUrl})에 연결할 수 없습니다.`, false);
    }
  });

  engineLoginForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    const serverUrl = currentSettings.serverUrl;
    const password = enginePasswordInput.value;
    enginePasswordInput.value = '';
    const res = await browser.runtime.sendMessage({ type: 'loginEngine', serverUrl, password });
    if (serverUrl !== currentSettings.serverUrl) return;
    showAlert(res?.ok ? '' : buildErrorMessage(res), false);
    if (res?.ok) {
      await refreshHealth();
      await refreshDownloads();
    }
  });

  serverUrlInput.addEventListener('change', async () => {
    await saveSettingsFromForm();
    updateEngineSettings();
  });
  qualitySelect.addEventListener('change', saveSettingsFromForm);
  formatSelect.addEventListener('change', saveSettingsFromForm);
  prefixCheckbox.addEventListener('change', saveSettingsFromForm);
  autoThumbnailsCheckbox.addEventListener('change', async () => {
    await saveSettingsFromForm();
    if (currentSettings.autoThumbnails) {
      for (const item of currentItems) {
        enqueueThumbnail(item, false);
      }
    } else {
      cancelThumbnailWork();
      renderMediaList(currentItems);
    }
  });

  copyOriginBtn.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(originInput.value);
      const prev = copyOriginBtn.textContent;
      copyOriginBtn.textContent = '복사됨';
      setTimeout(() => {
        copyOriginBtn.textContent = prev;
      }, 1200);
    } catch {
      showAlert('Origin 복사에 실패했습니다.', false);
    }
  });

  openEngineBtn.addEventListener('click', async () => {
    if (!await prepareEngine()) {
      return;
    }
    const base = MediaMatcher.normalizeServerUrl(currentSettings.serverUrl);
    await browser.tabs.create({ url: base });
  });

  window.addEventListener('pagehide', () => {
    clearInterval(historyPollTimer);
    historyPollTimer = null;
    cancelThumbnailWork();
    browser.runtime.sendMessage({ type: 'clearPreviewHeaders' }).catch(() => {});
  });

  init();
})();
