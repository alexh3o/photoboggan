// Chronological timeline scrubber (Immich-style) in a dedicated gutter beside #grid-view.
// Active only for date-sorted views when enabled in Display Options (shortcut B).
// 100% frontend, zero IPC calls, and zero work when disabled or non-chronological.
import './timeline-scrubber.css';
import { readBool } from './settings-defaults.js';
import { t, getLanguage, onLanguageChange } from './i18n.js';
import { photoTimeKey } from './date-filter.js';

const TRACK_PAD_PX = 10;
const HOVER_EDGE_PAD_PX = 12;
const LARGE_LAYOUT_THRESHOLD = 10000;
const L1_STRIDES = [1, 2, 3, 4, 5, 10, 20, 25, 50];
const MS_PER_DAY = 86400000;

let host = null;
let initialized = false;
let enabled = readBool('timelineScrollbar');
let visible = false;
let relayoutDepth = 0;

let scrubberEl = null;
let trackEl = null;
let marksEl = null;
let currentEl = null;
let hoverEl = null;
let hoverLabelEl = null;
let prevPageBtn = null;
let nextPageBtn = null;
let toggleInput = null;

let activeTier = 'year-month';
let activeSortKey = 'taken';
let activeSortOrder = 'desc';
let cachedContentHeight = 0;
let cachedTrackHeight = 0;
let cachedUsableHeight = 1;
let cachedSamples = [];
let cachedL1 = [];
let cachedL2 = [];
let cachedUnknownStartY = null;

let scrubbing = false;
let scrubPointerId = null;
let pendingScrollRatio = null;
let scrollFrame = 0;
let resizeFrame = 0;
let lastHoverText = '';

// Cached Intl.DateTimeFormat instances per language (cleared on language change).
let formattersLang = '';
let fmtMonthShort = null;
let fmtMonthLongYear = null;
let fmtDayMonthShort = null;
let fmtWeekRange = null;
let fmtWeekdayShort = null;

function ensureFormatters() {
  const lang = getLanguage();
  if (lang === formattersLang && fmtMonthShort) return;
  formattersLang = lang;
  fmtMonthShort = new Intl.DateTimeFormat(lang, { month: 'short', timeZone: 'UTC' });
  fmtMonthLongYear = new Intl.DateTimeFormat(lang, { month: 'long', year: 'numeric', timeZone: 'UTC' });
  fmtDayMonthShort = new Intl.DateTimeFormat(lang, { day: 'numeric', month: 'short', timeZone: 'UTC' });
  fmtWeekRange = new Intl.DateTimeFormat(lang, { day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC' });
  fmtWeekdayShort = new Intl.DateTimeFormat(lang, { weekday: 'short', day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC' });
}

function capitalize(text) {
  if (!text) return '';
  return text.charAt(0).toLocaleUpperCase(getLanguage()) + text.slice(1);
}

function isoMondayEpochDay(epochDay) {
  // 1970-01-01 (epochDay 0) was a Thursday (day 3 in Mon=0..Sun=6).
  return epochDay - (((epochDay + 3) % 7 + 7) % 7);
}

// Fast date extraction without creating Date objects in tight loops for 'taken'.
function createDayCache() {
  let lastDayKey = -1;
  let lastEpochDay = 0;
  return (year, month, day, dayKey) => {
    if (dayKey !== lastDayKey) {
      lastDayKey = dayKey;
      lastEpochDay = Math.floor(Date.UTC(year, month - 1, day) / MS_PER_DAY);
    }
    return lastEpochDay;
  };
}

function extractPhotoDate(photo, sortKey, toEpochDay) {
  if (!photo) return null;
  if (sortKey === 'modified') {
    const ms = host.photoModifiedTime(photo);
    if (!(ms > 0)) return null;
    const d = new Date(ms);
    const year = d.getFullYear();
    const month = d.getMonth() + 1;
    const day = d.getDate();
    const hour = d.getHours();
    const dayKey = year * 10000 + month * 100 + day;
    return { year, month, day, hour, dayKey, epochDay: toEpochDay(year, month, day, dayKey) };
  }
  const tk = photoTimeKey(photo);
  if (tk === null || tk === undefined) return null;
  const dayKey = Math.floor(tk / 1000000);
  const year = Math.floor(dayKey / 10000);
  const month = Math.floor(dayKey / 100) % 100;
  const day = dayKey % 100;
  const hour = Math.floor(tk / 10000) % 100;
  if (year < 1000 || month < 1 || month > 12 || day < 1 || day > 31) return null;
  return { year, month, day, hour, dayKey, epochDay: toEpochDay(year, month, day, dayKey) };
}

function collectSamples(photos, layouts, sortKey) {
  const toEpochDay = createDayCache();
  const samples = [];
  let unknownStartY = null;
  const stepByRow = layouts.length > LARGE_LAYOUT_THRESHOLD;
  let lastRowY = -1;

  for (let i = 0; i < layouts.length; i++) {
    const layout = layouts[i];
    const rowY = Math.floor(layout.y);
    if (stepByRow && rowY === lastRowY && i !== layouts.length - 1) continue;
    lastRowY = rowY;
    const parsed = extractPhotoDate(photos[layout.index], sortKey, toEpochDay);
    if (!parsed) {
      if (unknownStartY === null) unknownStartY = layout.y;
      continue;
    }
    parsed.y = layout.y;
    parsed.mondayEpochDay = isoMondayEpochDay(parsed.epochDay);
    samples.push(parsed);
  }
  return { samples, unknownStartY };
}

function chooseTier(samples) {
  const n = samples.length;
  const p05 = n < 20 ? samples[0] : samples[Math.floor(n * 0.05)];
  const p95 = n < 20 ? samples[n - 1] : samples[Math.floor((n - 1) * 0.95)];
  const spanDays = Math.abs(p95.epochDay - p05.epochDay);

  const years = new Set();
  const months = new Set();
  const weeks = new Set();
  for (let i = 0; i < n; i++) {
    const s = samples[i];
    years.add(s.year);
    if (months.size < 4) months.add(s.year * 12 + s.month);
    if (weeks.size < 4) weeks.add(s.mondayEpochDay);
  }

  if (spanDays >= 365 || years.size >= 3) return { tier: 'year-month', multiYear: years.size > 1 };
  if (spanDays >= 45 || months.size >= 3) return { tier: 'month-week', multiYear: years.size > 1 };
  if (spanDays >= 10 || weeks.size >= 3) return { tier: 'week-day', multiYear: years.size > 1 };
  return { tier: 'day-hour', multiYear: years.size > 1 };
}

function formatL1Label(sample, tier, multiYear, prevYear) {
  ensureFormatters();
  if (tier === 'year-month') return String(sample.year);
  if (tier === 'month-week') {
    const monthText = capitalize(fmtMonthShort.format(new Date(Date.UTC(sample.year, sample.month - 1, 1))));
    if (multiYear && (prevYear === null || sample.year !== prevYear)) {
      return `${monthText} ${String(sample.year).slice(-2)}`;
    }
    return monthText;
  }
  if (tier === 'week-day') {
    return fmtDayMonthShort.format(new Date(sample.mondayEpochDay * MS_PER_DAY));
  }
  return fmtDayMonthShort.format(new Date(sample.epochDay * MS_PER_DAY));
}

function buildTransitions(samples, tier, multiYear, unknownStartY, isDesc) {
  const l1 = [];
  const l2 = [];
  let lastL1Key = null;
  let lastL2Key = null;
  let prevL1Year = null;

  for (let i = 0; i < samples.length; i++) {
    const s = samples[i];
    let l1Key;
    let l2Key;
    if (tier === 'year-month') {
      l1Key = s.year;
      l2Key = s.year * 12 + s.month;
    } else if (tier === 'month-week') {
      l1Key = s.year * 12 + s.month;
      l2Key = s.mondayEpochDay;
    } else if (tier === 'week-day') {
      l1Key = s.mondayEpochDay;
      l2Key = s.dayKey;
    } else {
      l1Key = s.dayKey;
      l2Key = s.dayKey * 24 + s.hour;
    }

    if (l1Key !== lastL1Key) {
      l1.push({ key: l1Key, y: s.y, label: formatL1Label(s, tier, multiYear, prevL1Year), unknown: false });
      lastL1Key = l1Key;
      prevL1Year = s.year;
    } else if (isDesc) {
      // In descending order, the chronological start of a period is its last (oldest) row.
      l1[l1.length - 1].y = s.y;
    }
    if (l2Key !== lastL2Key) {
      l2.push({ key: l2Key, y: s.y });
      lastL2Key = l2Key;
    } else if (isDesc) {
      l2[l2.length - 1].y = s.y;
    }
  }

  if (unknownStartY !== null) {
    l1.push({ key: 'unknown', y: unknownStartY, label: '—', unknown: true });
  }
  return { l1, l2 };
}

function measureTrack() {
  if (!trackEl) return;
  cachedTrackHeight = trackEl.clientHeight;
  cachedUsableHeight = Math.max(1, cachedTrackHeight - 2 * TRACK_PAD_PX);
}

function toTrackY(gridY) {
  if (cachedContentHeight <= 0) return TRACK_PAD_PX;
  const ratio = Math.min(1, Math.max(0, gridY / cachedContentHeight));
  return TRACK_PAD_PX + ratio * cachedUsableHeight;
}

function renderMarks() {
  if (!visible || !marksEl || !trackEl) return;
  measureTrack();
  if (cachedTrackHeight <= 0) return;

  const rootFontSize = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  const minLabelGap = Math.max(16, Math.round(rootFontSize * 1.35));
  const minDotGap = Math.max(7, Math.round(rootFontSize * 0.55));

  const datedL1 = [];
  let unknownMark = null;
  for (const item of cachedL1) {
    if (item.unknown) unknownMark = item;
    else datedL1.push(item);
  }

  const cap = Math.max(2, Math.floor(cachedUsableHeight / minLabelGap));
  let stride = L1_STRIDES[L1_STRIDES.length - 1];
  for (const candidate of L1_STRIDES) {
    if (Math.ceil(datedL1.length / candidate) <= cap) {
      stride = candidate;
      break;
    }
  }

  const placedMajor = [];
  const minorDotYs = [];
  let lastLabelY = null;

  for (let i = 0; i < datedL1.length; i++) {
    const item = datedL1[i];
    const ty = toTrackY(item.y);
    const isLast = i === datedL1.length - 1;
    const wantLabel = (i % stride === 0) || (isLast && !unknownMark);
    if (wantLabel && (lastLabelY === null || ty - lastLabelY >= minLabelGap)) {
      placedMajor.push({ ty, label: item.label });
      lastLabelY = ty;
    } else {
      minorDotYs.push(ty);
    }
  }

  if (unknownMark) {
    const ty = toTrackY(unknownMark.y);
    if (lastLabelY === null || ty - lastLabelY >= minLabelGap) {
      placedMajor.push({ ty, label: unknownMark.label });
      lastLabelY = ty;
    } else {
      minorDotYs.push(ty);
    }
  }

  for (const item of cachedL2) {
    minorDotYs.push(toTrackY(item.y));
  }
  minorDotYs.sort((a, b) => a - b);

  const placedMinorYs = [];
  let lastMinorY = null;
  for (const ty of minorDotYs) {
    if (lastMinorY !== null && ty - lastMinorY < minDotGap) continue;
    let tooCloseToMajor = false;
    for (const major of placedMajor) {
      if (Math.abs(ty - major.ty) < minDotGap) {
        tooCloseToMajor = true;
        break;
      }
    }
    if (tooCloseToMajor) continue;
    placedMinorYs.push(ty);
    lastMinorY = ty;
  }

  const frag = document.createDocumentFragment();
  for (const major of placedMajor) {
    const row = document.createElement('div');
    row.className = 'timeline-mark is-major';
    row.style.setProperty('--mark-y', `${Math.round(major.ty)}px`);
    const label = document.createElement('span');
    label.className = 'timeline-label';
    label.textContent = major.label;
    const dot = document.createElement('span');
    dot.className = 'timeline-dot major';
    row.append(label, dot);
    frag.append(row);
  }
  for (const ty of placedMinorYs) {
    const row = document.createElement('div');
    row.className = 'timeline-mark is-minor';
    row.style.setProperty('--mark-y', `${Math.round(ty)}px`);
    const dot = document.createElement('span');
    dot.className = 'timeline-dot';
    row.append(dot);
    frag.append(row);
  }
  marksEl.replaceChildren(frag);
}

function setVisibility(nextVisible) {
  if (visible === nextVisible) return false;
  visible = nextVisible;
  if (scrubberEl) scrubberEl.hidden = !visible;
  host?.gridContainer?.classList.toggle('timeline-active', visible);
  if (!visible) {
    hideHover();
    cachedSamples = [];
    cachedL1 = [];
    cachedL2 = [];
    cachedUnknownStartY = null;
    if (marksEl) marksEl.replaceChildren();
  }
  return true;
}

export function isTimelineScrubberVisible() {
  return visible;
}

export function refreshTimelineScrubber() {
  if (!initialized || !host) return;
  const grid = host.gridContainer;
  const photos = host.getPhotos();
  const layouts = host.getPhotoLayouts();
  const contentHeight = host.getLayoutContentHeight();
  const pager = host.getPagerState();

  const eligible = enabled
    && host.isChronologicalSort()
    && !grid.hidden
    && photos.length > 0
    && layouts.length > 0;

  if (!eligible) {
    if (setVisibility(false) && relayoutDepth < 1) {
      relayoutDepth++;
      try { host.requestGridRelayout(); } finally { relayoutDepth--; }
    }
    return;
  }

  const hasOverflow = contentHeight > grid.clientHeight + 2 || pager.count > 1;
  activeSortKey = host.getSortKey();
  activeSortOrder = host.getSortOrder ? host.getSortOrder() : 'desc';
  const { samples, unknownStartY } = hasOverflow
    ? collectSamples(photos, layouts, activeSortKey)
    : { samples: [], unknownStartY: null };

  const shouldShow = hasOverflow && samples.length > 0;
  const visibilityChanged = setVisibility(shouldShow);

  if (visibilityChanged && relayoutDepth < 1) {
    relayoutDepth++;
    try {
      host.requestGridRelayout();
    } finally {
      relayoutDepth--;
    }
    return;
  }

  if (!shouldShow) return;

  cachedContentHeight = contentHeight;
  cachedSamples = samples;
  cachedUnknownStartY = unknownStartY;
  const { tier, multiYear } = chooseTier(samples);
  activeTier = tier;
  const { l1, l2 } = buildTransitions(samples, tier, multiYear, unknownStartY, activeSortOrder === 'desc');
  cachedL1 = l1;
  cachedL2 = l2;
  renderMarks();
  syncTimelineScrubberScroll();
  syncTimelineScrubberPager();
}

export function syncTimelineScrubberScroll() {
  if (!visible || !currentEl || !trackEl || !host) return;
  if (cachedTrackHeight <= 0) measureTrack();
  const grid = host.gridContainer;
  const maxScroll = Math.max(0, cachedContentHeight - grid.clientHeight);
  const ratio = maxScroll > 0 ? Math.min(1, Math.max(0, grid.scrollTop / maxScroll)) : 0;
  const y = TRACK_PAD_PX + ratio * cachedUsableHeight;
  currentEl.style.transform = `translate3d(0, ${y.toFixed(1)}px, 0) translateY(-50%)`;
  trackEl.setAttribute('aria-valuenow', String(Math.round(ratio * 100)));
}

export function syncTimelineScrubberPager() {
  if (!initialized || !host || !prevPageBtn || !nextPageBtn) return;
  const { page, count, busy } = host.getPagerState();
  const paged = count > 1;
  prevPageBtn.hidden = !paged;
  nextPageBtn.hidden = !paged;
  if (!paged) return;
  const format = v => v.toLocaleString(getLanguage());
  prevPageBtn.disabled = busy || page <= 0;
  nextPageBtn.disabled = busy || page >= count - 1;
  prevPageBtn.title = t('Previous page ({page} / {total})', { page: format(Math.max(1, page)), total: format(count) });
  nextPageBtn.title = t('Next page ({page} / {total})', { page: format(Math.min(count, page + 2)), total: format(count) });
}

function photoAtY(targetY) {
  const layouts = host.getPhotoLayouts();
  if (!layouts.length) return null;
  let low = 0;
  let high = layouts.length - 1;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if (layouts[mid].y <= targetY) low = mid;
    else high = mid - 1;
  }
  const photos = host.getPhotos();
  return photos[layouts[low].index] ?? null;
}

function formatHoverLabel(photo, tier, sortKey) {
  const parsed = extractPhotoDate(photo, sortKey, createDayCache());
  if (!parsed) return t('Unknown date');
  ensureFormatters();
  if (tier === 'year-month') {
    return capitalize(fmtMonthLongYear.format(new Date(Date.UTC(parsed.year, parsed.month - 1, 1))));
  }
  if (tier === 'month-week') {
    const mondayDay = isoMondayEpochDay(parsed.epochDay);
    const monday = new Date(mondayDay * MS_PER_DAY);
    const sunday = new Date((mondayDay + 6) * MS_PER_DAY);
    return fmtWeekRange.formatRange(monday, sunday);
  }
  if (tier === 'week-day') {
    return capitalize(fmtWeekdayShort.format(new Date(parsed.epochDay * MS_PER_DAY)));
  }
  const dayText = fmtDayMonthShort.format(new Date(parsed.epochDay * MS_PER_DAY));
  const hourText = `${String(parsed.hour).padStart(2, '0')}:00`;
  return `${dayText} · ${hourText}`;
}

function ratioFromClientY(clientY) {
  const rect = trackEl.getBoundingClientRect();
  if (cachedTrackHeight !== rect.height) {
    cachedTrackHeight = rect.height;
    cachedUsableHeight = Math.max(1, cachedTrackHeight - 2 * TRACK_PAD_PX);
  }
  return Math.min(1, Math.max(0, (clientY - rect.top - TRACK_PAD_PX) / cachedUsableHeight));
}

function updateHoverAt(clientY) {
  if (!visible || !hoverEl || !hoverLabelEl || !trackEl) return;
  const ratio = ratioFromClientY(clientY);
  const clampedY = Math.min(
    Math.max(HOVER_EDGE_PAD_PX, cachedTrackHeight - HOVER_EDGE_PAD_PX),
    Math.max(HOVER_EDGE_PAD_PX, TRACK_PAD_PX + ratio * cachedUsableHeight),
  );
  hoverEl.hidden = false;
  hoverEl.style.transform = `translate3d(0, ${clampedY.toFixed(1)}px, 0)`;
  trackEl.classList.add('has-hover');

  const photo = photoAtY(ratio * cachedContentHeight);
  const label = formatHoverLabel(photo, activeTier, activeSortKey);
  if (label !== lastHoverText) {
    hoverLabelEl.textContent = label;
    lastHoverText = label;
  }
  return ratio;
}

function hideHover() {
  if (!hoverEl || !trackEl) return;
  hoverEl.hidden = true;
  trackEl.classList.remove('has-hover');
  lastHoverText = '';
}

function scheduleScrollToRatio(ratio) {
  pendingScrollRatio = ratio;
  if (scrollFrame) return;
  scrollFrame = requestAnimationFrame(() => {
    scrollFrame = 0;
    if (pendingScrollRatio === null || !host) return;
    const grid = host.gridContainer;
    const maxScroll = Math.max(0, cachedContentHeight - grid.clientHeight);
    grid.scrollTop = pendingScrollRatio * maxScroll;
    pendingScrollRatio = null;
  });
}

export function toggleTimelineScrollbar({ fromShortcut = false } = {}) {
  enabled = !enabled;
  localStorage.setItem('timelineScrollbar', String(enabled));
  if (toggleInput) toggleInput.checked = enabled;
  refreshTimelineScrubber();
  if (fromShortcut && host?.showToast) {
    if (!enabled) host.showToast(t('Standard scrollbar enabled'));
    else if (!host.isChronologicalSort()) host.showToast(t('Timeline scrollbar enabled (available when sorted by date)'));
    else host.showToast(t('Timeline scrollbar enabled'));
  }
}

export function initTimelineScrubber(deps) {
  if (initialized) return;
  host = deps;
  initialized = true;

  scrubberEl = document.getElementById('timeline-scrubber');
  trackEl = document.getElementById('timeline-track');
  marksEl = document.getElementById('timeline-marks');
  currentEl = document.getElementById('timeline-current');
  hoverEl = document.getElementById('timeline-hover');
  hoverLabelEl = document.getElementById('timeline-hover-label');
  prevPageBtn = document.getElementById('timeline-page-prev');
  nextPageBtn = document.getElementById('timeline-page-next');
  toggleInput = document.getElementById('timeline-scrollbar-toggle');

  if (toggleInput) {
    toggleInput.checked = enabled;
    toggleInput.addEventListener('change', () => {
      enabled = toggleInput.checked;
      localStorage.setItem('timelineScrollbar', String(enabled));
      refreshTimelineScrubber();
    });
  }

  prevPageBtn?.addEventListener('click', () => {
    const { page, busy } = host.getPagerState();
    if (!busy && page > 0) host.goToPhotoPage(page - 1, { scrollTo: 'bottom' });
  });

  nextPageBtn?.addEventListener('click', () => {
    const { page, count, busy } = host.getPagerState();
    if (!busy && page < count - 1) host.goToPhotoPage(page + 1, { scrollTo: 'top' });
  });

  if (trackEl) {
    trackEl.addEventListener('pointerenter', event => {
      if (!visible) return;
      updateHoverAt(event.clientY);
    });

    trackEl.addEventListener('pointermove', event => {
      if (!visible) return;
      const ratio = updateHoverAt(event.clientY);
      if (scrubbing && event.pointerId === scrubPointerId && ratio !== undefined) {
        scheduleScrollToRatio(ratio);
      }
    });

    trackEl.addEventListener('pointerdown', event => {
      if (!visible || event.button !== 0) return;
      event.preventDefault();
      scrubbing = true;
      scrubPointerId = event.pointerId;
      trackEl.setPointerCapture(event.pointerId);
      trackEl.classList.add('scrubbing');
      scrubberEl?.classList.add('scrubbing');
      const ratio = updateHoverAt(event.clientY);
      if (ratio !== undefined) scheduleScrollToRatio(ratio);
    });

    const endScrub = event => {
      if (!scrubbing || event.pointerId !== scrubPointerId) return;
      scrubbing = false;
      scrubPointerId = null;
      trackEl.classList.remove('scrubbing');
      scrubberEl?.classList.remove('scrubbing');
      if (trackEl.hasPointerCapture(event.pointerId)) trackEl.releasePointerCapture(event.pointerId);
      const rect = trackEl.getBoundingClientRect();
      const inside = event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom;
      if (!inside) hideHover();
    };

    trackEl.addEventListener('pointerup', endScrub);
    trackEl.addEventListener('pointercancel', endScrub);
    trackEl.addEventListener('pointerleave', () => {
      if (!scrubbing) hideHover();
    });

    new ResizeObserver(() => {
      if (!visible || resizeFrame) return;
      resizeFrame = requestAnimationFrame(() => {
        resizeFrame = 0;
        if (!visible) return;
        renderMarks();
        syncTimelineScrubberScroll();
      });
    }).observe(trackEl);
  }

  scrubberEl?.addEventListener('wheel', event => {
    if (!visible) return;
    event.preventDefault();
    const grid = host.gridContainer;
    const step = event.deltaMode === 1 ? event.deltaY * 40 : event.deltaMode === 2 ? event.deltaY * grid.clientHeight : event.deltaY;
    grid.scrollTop += step;
  }, { passive: false });

  window.addEventListener('blur', () => {
    scrubbing = false;
    scrubPointerId = null;
    trackEl?.classList.remove('scrubbing');
    scrubberEl?.classList.remove('scrubbing');
    hideHover();
  });

  onLanguageChange(() => {
    formattersLang = '';
    if (visible) {
      const { tier, multiYear } = chooseTier(cachedSamples);
      activeTier = tier;
      const { l1, l2 } = buildTransitions(cachedSamples, tier, multiYear, cachedUnknownStartY, activeSortOrder === 'desc');
      cachedL1 = l1;
      cachedL2 = l2;
      renderMarks();
    }
    syncTimelineScrubberPager();
  });
}
