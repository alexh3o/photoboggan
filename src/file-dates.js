// Info tab "Date taken" row:
// - hover tooltip showing OS file creation and modification dates (read on hover via `get_file_dates`);
// - live UTC timezone offset badge read on demand (`get_photo_date_offset`) and appended next to `#exif-date`;
// - clickable row (`exif-editable`) opening the Date Edit modal for the current selection.
import { invoke } from '@tauri-apps/api/core';
import { getLanguage, labelWithColon, t, onLanguageChange } from './i18n.js';

let row = null; // <li> of the "Date taken" row
let valueEl = null; // <span id="exif-date">
let activePath = null; // path of the photo shown in the Info tab, null when there is none or in composite mode
let canEdit = false; // true when one or more photos are selected (even in composite mode where activePath is null)
let token = 0; // a more recent hover or photo change makes the read in progress obsolete
let offsetToken = 0;
let onLayoutChange = null;

const formatDate = millis => {
  if (!Number.isFinite(millis)) return '-';
  return new Date(millis).toLocaleString(getLanguage(), { dateStyle: 'medium', timeStyle: 'medium' });
};

/** Wires the tooltip, click-to-edit action, and live offset display on the `#exif-date` row. */
export function initFileDates({ onEditDate = null, onLayoutChange: layoutCallback = null } = {}) {
  onLayoutChange = layoutCallback;
  valueEl = document.getElementById('exif-date');
  row = valueEl?.closest('li') ?? null;
  if (!row || !valueEl) {
    console.error('Infobulle des dates du fichier : ligne « Date prise de vue » introuvable dans index.html');
    return;
  }
  if (onEditDate) {
    row.classList.add('exif-editable');
    row.tabIndex = 0;
    row.setAttribute('role', 'button');
    row.addEventListener('click', () => { if (canEdit) onEditDate(); });
    row.addEventListener('keydown', event => {
      if (event.key === 'Enter' && canEdit) { event.preventDefault(); onEditDate(); }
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
        row.title = onEditDate ? `${base}\n${t('Click to edit shooting date')}` : base;
      })
      .catch(error => console.error('Lecture des dates du fichier impossible', error));
  });
  onLanguageChange(() => {
    if (row) row.title = canEdit && !activePath && onEditDate ? t('Click to edit shooting date') : '';
  });
}

/** Called when the Info tab shows another photo (`photo`: element of the displayed list, null when there is none or in composite mode). */
export function renderFileDates(photo, { multi = false } = {}) {
  canEdit = Boolean(photo?.path) || multi;
  activePath = multi ? null : (photo?.path || null);
  token++;
  const currentOffsetToken = ++offsetToken;
  if (row) row.title = multi && row.classList.contains('exif-editable') ? t('Click to edit shooting date') : '';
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
