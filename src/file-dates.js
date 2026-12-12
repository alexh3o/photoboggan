// Info tab "Date taken" row:
// - hover tooltip showing OS file creation and modification dates (read on hover via `get_file_dates`) + click/right-click help;
// - live UTC timezone offset badge read on demand (`get_photo_date_offset`) and appended next to `#exif-date`;
// - left-click filters on the photo's day (`onFilterDate`); right-click opens the date context menu (`onContextMenu`).
import { invoke } from '@tauri-apps/api/core';
import { getLanguage, labelWithColon, t, onLanguageChange } from './i18n.js';

let row = null; // <li> of the "Date taken" row
let valueEl = null; // <span id="exif-date">
let activePath = null; // path of the photo shown in the Info tab, null when there is none or in composite mode
let canFilter = false; // true when a single valid shooting date or a valid date range is displayed
let isRange = false; // true when a multi-day range is displayed in composite mode
let canContext = false; // true when one or more photos are selected
let token = 0; // a more recent hover or photo change makes the read in progress obsolete
let offsetToken = 0;
let onLayoutChange = null;
let onFilterDateCallback = null;

const formatDate = millis => {
  if (!Number.isFinite(millis)) return '-';
  return new Date(millis).toLocaleString(getLanguage(), { dateStyle: 'medium', timeStyle: 'medium' });
};

function dateHelpText() {
  if (canFilter) {
    const clickLine = isRange ? t('`Click`: filter on this range') : t('`Click`: filter on this day');
    return `${clickLine}\n${t('`Right-click`: more date options')}`;
  }
  if (canContext) return t('`Right-click`: edit shooting date');
  return '';
}

function syncRowInteractive() {
  if (!row) return;
  const interactive = Boolean(onFilterDateCallback && canFilter);
  row.classList.toggle('exif-editable', interactive);
  row.classList.toggle('exif-has-menu', !interactive && canContext);
  if (interactive) {
    row.tabIndex = 0;
    row.setAttribute('role', 'button');
  } else {
    row.removeAttribute('tabindex');
    row.removeAttribute('role');
  }
  if (!activePath) row.title = dateHelpText();
}

/** Wires the tooltip, click-to-filter action, context menu, and live offset display on the `#exif-date` row. */
export function initFileDates({ onFilterDate = null, onContextMenu = null, onLayoutChange: layoutCallback = null } = {}) {
  onLayoutChange = layoutCallback;
  onFilterDateCallback = onFilterDate;
  valueEl = document.getElementById('exif-date');
  row = valueEl?.closest('li') ?? null;
  if (!row || !valueEl) {
    console.error('Infobulle des dates du fichier : ligne « Date prise de vue » introuvable dans index.html');
    return;
  }
  if (onFilterDate) {
    row.addEventListener('click', () => { if (canFilter) onFilterDate(); });
    row.addEventListener('keydown', event => {
      if (event.key === 'Enter' && canFilter) { event.preventDefault(); onFilterDate(); }
    });
  }
  if (onContextMenu) {
    row.addEventListener('contextmenu', event => {
      if (!canContext) return;
      event.preventDefault();
      onContextMenu(event);
    });
  }
  row.addEventListener('mouseenter', () => {
    if (!activePath) return;
    const path = activePath;
    const current = ++token;
    invoke('get_file_dates', { path })
      .then(dates => {
        if (current !== token || path !== activePath) return;
        const base = `${labelWithColon('File created')} ${formatDate(dates.created)}\n${labelWithColon('File modified')} ${formatDate(dates.modified)}`;
        const help = dateHelpText();
        row.title = help ? `${base}\n---\n${help}` : base;
      })
      .catch(error => console.error('Lecture des dates du fichier impossible', error));
  });
  onLanguageChange(() => {
    if (row) row.title = !activePath ? dateHelpText() : '';
  });
}

/** Called when the Info tab shows another photo (`photo`: element of the displayed list, null when there is none or in composite mode). */
export function renderFileDates(photo, { multi = false, hasSingleDate = false, hasDateRange = false } = {}) {
  canContext = Boolean(photo?.path) || multi;
  canFilter = multi ? (hasSingleDate || hasDateRange) : Boolean(photo?.path && hasSingleDate);
  isRange = multi && hasDateRange && !hasSingleDate;
  activePath = multi ? null : (photo?.path || null);
  token++;
  const currentOffsetToken = ++offsetToken;
  syncRowInteractive();
  if (row && activePath) row.title = dateHelpText();
  if (!valueEl) return;
  valueEl.querySelector('.exif-date-offset')?.remove();
  if (multi || !photo?.path || !photo.date_taken) return;
  invoke('get_photo_date_offset', { path: photo.path })
    .then(offset => {
      if (currentOffsetToken !== offsetToken || photo.path !== activePath || !offset) return;
      valueEl.querySelector('.exif-date-offset')?.remove();
      const span = document.createElement('span');
      span.className = 'exif-date-offset';
      span.textContent = ` (${offset})`;
      valueEl.append(span);
      onLayoutChange?.();
    })
    .catch(() => {});
}
