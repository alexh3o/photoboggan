// Date Edit dialog: set fixed date, shift (manual or reference photo), initialize from OS file date,
// or adjust UTC timezone offset, with live paginated preview and session Undo.
import './date-edit.css';
import { invoke } from '@tauri-apps/api/core';
import { t, tp } from './i18n.js';
import { readBool, writeStored } from './settings-defaults.js';
import { createModal, confirmDialog } from './photo-actions.js';
import { runLocked, isWriteLocked, failureDetailsAction, formatFailureError } from './metadata-writes.js';
import { pushUndo, hasUndo, undoToastActions, historyToastAction, formatUndoToast, itemKindForPaths, baseName } from './undo.js';
import {
  parseLocalDateTime, formatLocalDateTime, parseOffsetMinutes, formatOffsetMinutes,
  localSystemOffsetMinutes, diffDateTime, planDateEdits,
} from './date-edit-engine.js';

const PAGE_SIZE = 10;
const KEYS = {
  digitized: 'dateEditWriteDigitized',
  modify: 'dateEditWriteModify',
  mtime: 'dateEditSyncFileMtime',
};

let host = {
  showToast: () => {},
  isBusy: () => false,
  onDatesUpdated: () => {},
};

export function initDateEdit(options) {
  host = { ...host, ...options };
}

const el = (tag, className = '', text = '') => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
};

function formatPreviewDate(date, offset) {
  if (!date) return '-';
  return offset ? `${date} (${offset})` : date;
}

function defaultSetDateTime(inspected) {
  const firstDated = inspected.find(p => parseLocalDateTime(p.date_taken));
  if (firstDated) {
    const [d, tm] = firstDated.date_taken.split(' ');
    return { date: d, time: tm || '12:00:00' };
  }
  const now = new Date();
  const pad = n => String(n).padStart(2, '0');
  return {
    date: `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`,
    time: '12:00:00',
  };
}

function buildOffsetControls(getOffset, setOffset) {
  const wrap = el('div', 'date-edit-row');
  const input = el('input');
  input.type = 'text';
  input.className = 'date-edit-offset';
  input.placeholder = '+02:00';
  input.value = getOffset();
  input.setAttribute('aria-label', t('Timezone offset'));
  input.addEventListener('input', () => setOffset(input.value));
  const localBtn = el('button', 'date-edit-local-btn', t('Local'));
  localBtn.type = 'button';
  localBtn.title = t('Use the computer local timezone');
  localBtn.addEventListener('click', () => {
    const localStr = formatOffsetMinutes(localSystemOffsetMinutes()) || '+00:00';
    input.value = localStr;
    setOffset(localStr);
  });
  wrap.append(input, localBtn);
  return { wrap, input };
}

function buildSnapshotMap(inspected, syncMtime) {
  const map = new Map();
  for (const p of inspected) {
    map.set(p.photo_id, {
      photo_id: p.photo_id,
      path: p.path,
      origDate: p.date_taken ? p.date_taken : null,
      origOffset: p.date_offset ?? null,
      origDigitized: p.digitized_date ?? null,
      origDigitizedOffset: p.digitized_offset ?? null,
      origModify: p.modify_date ?? null,
      origModifyOffset: p.modify_offset ?? null,
      origMtimeMs: syncMtime && p.file_modified_ms > 0 ? p.file_modified_ms : null,
      isVideoWithoutXmp: Boolean(p.is_video && !p.video_has_xmp_date),
    });
  }
  return map;
}

async function confirmExternalModifications(targets) {
  const check = targets
    .filter(t => t.effective_modified > 0)
    .map(t => ({ path: t.path, expected_effective_modified: t.effective_modified }));
  if (!check.length) return true;
  try {
    const modifiedExternally = await invoke('check_external_modifications', { targets: check });
    if (modifiedExternally.length > 0) {
      return confirmDialog({
        title: t('External modification detected'),
        message: tp('{count} file was modified outside photoboggan since this action. Undoing will overwrite those external changes. Continue?', modifiedExternally.length),
        confirmLabel: t('Undo anyway'),
        cancelLabel: t('Cancel'),
        focusCancel: true,
      });
    }
  } catch (error) {
    console.debug('External modification check failed', error);
  }
  return true;
}

function executeDateApply({ items, snapshots, summaryLabel, writeDigitized = false, writeModify = false, isRestore = false }) {
  return new Promise(resolve => {
    runLocked('apply_date_changes', { items }, items.length, (result, error) => {
      if (!result) {
        host.showToast(t('Date update failed: {error}', { error: String(error ?? '') }));
        resolve(false);
        return;
      }
      const updatedAll = [...(result.updated ?? []), ...(result.sibling_updates ?? [])];
      if (updatedAll.length) host.onDatesUpdated(updatedAll);

      let undoEntry = null;
      if (!isRestore && (result.updated ?? []).length > 0 && snapshots) {
        const restoreItems = [];
        const verifyTargets = [];
        for (const u of result.updated) {
          const snap = snapshots.get(u.photo_id);
          if (!snap) continue;
          verifyTargets.push({ path: u.path, effective_modified: u.effective_modified });
          const targetDate = snap.isVideoWithoutXmp ? null : snap.origDate;
          const targetOffset = targetDate === null ? '' : (snap.origOffset ?? '');
          restoreItems.push({
            photoId: u.photo_id,
            targetDate,
            targetOffset,
            writeDigitized: false,
            writeModify: false,
            syncFileMtime: false,
            digitizedOverride: writeDigitized ? (snap.origDigitized ?? '') : null,
            digitizedOffsetOverride: writeDigitized ? (snap.origDigitizedOffset ?? '') : null,
            modifyOverride: writeModify ? (snap.origModify ?? '') : null,
            modifyOffsetOverride: writeModify ? (snap.origModifyOffset ?? '') : null,
            restoreMtimeMs: snap.origMtimeMs,
          });
        }
        if (restoreItems.length > 0) {
          const paths = result.updated.map(u => u.path);
          const meta = {
            kind: 'date_edit',
            count: restoreItems.length,
            itemKind: itemKindForPaths(paths),
            filename: restoreItems.length === 1 ? baseName(paths[0]) : null,
            summary: summaryLabel,
          };
          undoEntry = pushUndo('common', {
            meta,
            canRun: async () => {
              if (isWriteLocked() || host.isBusy()) {
                host.showToast(t('Wait for the running file task to finish.'));
                return false;
              }
              return confirmExternalModifications(verifyTargets);
            },
            run: async () => {
              const ok = await executeDateApply({ items: restoreItems, snapshots: null, summaryLabel, isRestore: true });
              if (ok) {
                host.showToast(formatUndoToast(meta), false, hasUndo('common') ? historyToastAction() : null);
              }
            },
          });
        }
      }

      if (!isRestore) {
        const mappedFailures = (result.failed ?? []).map(f => (
          f.error === 'shared_sidecar_date_conflict' ? { ...f, error: t('Shared sidecar conflict') } : f
        ));
        const messages = [];
        if ((result.updated ?? []).length) {
          messages.push(tp('{count} file updated', result.updated.length));
        }
        if (mappedFailures.length) {
          console.error('Date update failures', mappedFailures);
          messages.push(tp('{count} failure: {error}', mappedFailures.length, { error: formatFailureError(mappedFailures[0]) }));
        }
        if (result.cancelled) {
          messages.push(tp('{count} file not processed (task stopped)', result.cancelled));
        }
        const action = failureDetailsAction(t('Some files could not be updated'), mappedFailures)
          ?? (undoEntry ? undoToastActions('common', undoEntry) : null);
        if (messages.length) host.showToast(messages.join(' · '), false, action);
      }
      resolve((result.updated ?? []).length > 0);
    });
  });
}

/**
 * Opens the Date Edit modal for `targets` (1 or more photos/videos).
 */
export async function openDateEdit(targets) {
  if (!targets?.length) return;
  if (isWriteLocked() || host.isBusy()) {
    host.showToast(t('Wait for the running file task to finish.'));
    return;
  }

  const modal = createModal({
    title: targets.length > 1
      ? `${t('Edit date taken')} (${tp('{count} file', targets.length)})`
      : t('Edit date taken'),
    cardClass: 'date-edit-card',
    focusSelector: 'button:not([disabled]), input:not([disabled]), select:not([disabled])',
  });
  const loading = el('p', 'date-edit-summary', t('Reading file metadata…'));
  modal.body.append(loading);

  let inspected;
  try {
    inspected = await invoke('inspect_photo_dates', { photoIds: targets.map(p => p.id) });
  } catch (error) {
    if (!modal.overlay.isConnected) return;
    loading.textContent = t('Could not read file metadata: {error}', { error: String(error) });
    loading.classList.add('has-problems');
    return;
  }
  if (!modal.overlay.isConnected) return;
  if (!inspected?.length) {
    loading.textContent = t('No matching files found in the catalogue.');
    return;
  }

  const localDefault = formatOffsetMinutes(localSystemOffsetMinutes()) || '+00:00';
  const defSet = defaultSetDateTime(inspected);
  const firstDated = inspected.find(p => parseLocalDateTime(p.date_taken)) ?? inspected[0];
  const [refInitDate, refInitTime] = (firstDated.date_taken || `${defSet.date} ${defSet.time}`).split(' ');

  const state = {
    mode: (inspected.length === 1 || inspected.every(p => !p.date_taken)) ? 'set' : 'shift',
    setDate: defSet.date,
    setTime: defSet.time,
    keepExistingTime: false,
    incrementEnabled: false,
    incrementValue: 1,
    incrementUnit: 'seconds',
    setTimezoneAction: 'keep',
    setTimezoneOffset: localDefault,

    shiftSign: 1,
    shiftYears: 0,
    shiftMonths: 0,
    shiftDays: 0,
    shiftHours: 0,
    shiftMinutes: 0,
    shiftSeconds: 0,
    shiftSource: 'manual',
    shiftTimezoneAction: 'keep',
    shiftTimezoneOffset: localDefault,
    refPhotoId: firstDated.photo_id,
    refNewDate: refInitDate,
    refNewTime: refInitTime || '12:00:00',

    fileDateSource: 'modified',
    onlyUndated: true,
    fileTimezoneAction: 'keep',
    fileTimezoneOffset: localDefault,

    tzTargetAction: 'set',
    tzTargetOffset: localDefault,
    tzPreserveInstant: false,
    tzAssumedSourceOffset: 'local',

    writeDigitized: readBool(KEYS.digitized),
    writeModify: readBool(KEYS.modify),
    syncFileMtime: readBool(KEYS.mtime),
  };

  let page = 0;
  let lastPlan = null;

  const tabs = el('div', 'ui-tabs settings-tabs date-edit-tabs');
  tabs.setAttribute('role', 'tablist');
  const modeContainer = el('div', 'date-edit-mode-wrap');
  const commonContainer = el('div', 'date-edit-common');
  const errorBox = el('p', 'date-edit-error');
  errorBox.hidden = true;
  const summaryEl = el('p', 'date-edit-summary');
  const previewList = el('ul', 'ui-list-box date-edit-preview');
  const pager = el('div', 'ui-pager');
  const prevBtn = el('button', 'ui-pager-btn', '‹');
  prevBtn.type = 'button';
  const pageLabel = el('span', 'ui-pager-label');
  const nextBtn = el('button', 'ui-pager-btn', '›');
  nextBtn.type = 'button';
  pager.append(prevBtn, pageLabel, nextBtn);

  const actions = el('div', 'confirm-actions date-edit-actions');
  const cancelBtn = el('button', '', t('Cancel'));
  cancelBtn.type = 'button';
  cancelBtn.addEventListener('click', () => modal.close());
  const applyBtn = el('button', 'btn-primary', t('Apply'));
  applyBtn.type = 'button';
  actions.append(cancelBtn, applyBtn);

  modal.card.insertBefore(tabs, modal.body);
  modal.body.replaceChildren(modeContainer, commonContainer, errorBox, summaryEl, previewList, pager);
  modal.card.append(actions);

  const MODE_DEFS = [
    ['set', t('Set'), t('Set date help')],
    ['shift', t('Shift date'), t('Shift date help')],
    ['from_file', t('From file'), t('From file help')],
    ['timezone', t('Timezone'), t('Timezone tab help')],
  ];
  const tabButtons = new Map();
  for (const [id, label, tip] of MODE_DEFS) {
    const btn = el('button', 'ui-tab settings-tab-btn date-edit-tab', label);
    btn.type = 'button';
    btn.title = tip;
    btn.setAttribute('role', 'tab');
    btn.setAttribute('aria-selected', 'false');
    btn.addEventListener('click', () => {
      state.mode = id;
      page = 0;
      renderModePanel();
      updatePreview();
    });
    tabButtons.set(id, btn);
    tabs.append(btn);
  }

  function renderCommonOptions() {
    const mkCheck = (label, checked, onChange) => {
      const lbl = el('label', 'date-edit-check');
      const cb = el('input');
      cb.type = 'checkbox';
      cb.checked = checked;
      cb.addEventListener('change', () => onChange(cb.checked));
      lbl.append(cb, el('span', '', label));
      return lbl;
    };
    const titleEl = el('span', 'date-edit-common-title', t('Also update:'));
    const row = el('div', 'date-edit-common-row');
    row.append(
      mkCheck(t('Digitization date (EXIF)'), state.writeDigitized, v => {
        state.writeDigitized = v;
        writeStored(KEYS.digitized, v);
      }),
      mkCheck(t('Modification date (EXIF)'), state.writeModify, v => {
        state.writeModify = v;
        writeStored(KEYS.modify, v);
      }),
      mkCheck(t('File modification date (OS)'), state.syncFileMtime, v => {
        state.syncFileMtime = v;
        writeStored(KEYS.mtime, v);
      }),
    );
    commonContainer.replaceChildren(titleEl, row);
  }

  function labeledField(labelText, control) {
    const wrap = el('label', 'date-edit-field');
    wrap.append(el('span', '', labelText), control);
    return wrap;
  }

  function buildSegmented(options, value, onChange) {
    const group = el('div', 'segmented-control date-edit-segmented');
    group.setAttribute('role', 'radiogroup');
    const buttons = [];
    for (const [val, label, tip] of options) {
      const btn = el('button', 'date-edit-segment', label);
      btn.type = 'button';
      if (tip) btn.title = tip;
      btn.setAttribute('role', 'radio');
      btn.setAttribute('aria-checked', String(val === value));
      btn.addEventListener('click', () => {
        for (const [b, v] of buttons) b.setAttribute('aria-checked', String(v === val));
        onChange(val);
      });
      buttons.push([btn, val]);
      group.append(btn);
    }
    return group;
  }

  function formatShiftSummary() {
    const parts = [];
    if (state.shiftDays) parts.push(`${state.shiftDays} ${t('d unit')}`);
    if (state.shiftHours) parts.push(`${state.shiftHours} ${t('h unit')}`);
    if (state.shiftMinutes) parts.push(`${state.shiftMinutes} ${t('min unit')}`);
    if (state.shiftSeconds || parts.length === 0) parts.push(`${state.shiftSeconds} ${t('s unit')}`);
    const sign = state.shiftSign < 0 ? '−' : '+';
    return `${t('Calculated shift:')} ${sign} ${parts.join(' ')}`;
  }

  function renderModePanel() {
    for (const [id, btn] of tabButtons) {
      const active = id === state.mode;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', String(active));
    }
    const panel = el('div', 'date-edit-panel');

    if (state.mode === 'set') {
      const dateIn = el('input');
      dateIn.type = 'date';
      dateIn.value = state.setDate;
      dateIn.addEventListener('input', () => { state.setDate = dateIn.value; updatePreview(); });

      const timeIn = el('input');
      timeIn.type = 'time';
      timeIn.step = '1';
      timeIn.value = state.setTime;
      timeIn.addEventListener('input', () => { state.setTime = timeIn.value; updatePreview(); });

      const keepTimeLbl = el('label', 'date-edit-check');
      keepTimeLbl.title = t('Change date only help');
      const keepTimeCb = el('input');
      keepTimeCb.type = 'checkbox';
      keepTimeCb.checked = state.keepExistingTime;
      keepTimeCb.addEventListener('change', () => { state.keepExistingTime = keepTimeCb.checked; updatePreview(); });
      keepTimeLbl.append(keepTimeCb, el('span', '', t('Change date only')));

      const dtRow = el('div', 'date-edit-row');
      dtRow.append(labeledField(t('Date'), dateIn), labeledField(t('Time'), timeIn), keepTimeLbl);
      panel.append(dtRow);

      // Increment row
      const incRow = el('div', 'date-edit-row');
      const incLbl = el('label', 'date-edit-check');
      incLbl.title = t('Increment between photos help');
      const incCb = el('input');
      incCb.type = 'checkbox';
      incCb.checked = state.incrementEnabled;
      const incVal = el('input');
      incVal.type = 'number';
      incVal.min = '1';
      incVal.className = 'date-edit-num';
      incVal.value = String(state.incrementValue);
      incVal.disabled = !state.incrementEnabled;
      const incUnit = el('select');
      for (const [u, lbl] of [['seconds', t('seconds')], ['minutes', t('minutes')], ['hours', t('hours')]]) {
        const o = el('option', '', lbl);
        o.value = u;
        incUnit.append(o);
      }
      incUnit.value = state.incrementUnit;
      incUnit.disabled = !state.incrementEnabled;
      incCb.addEventListener('change', () => {
        state.incrementEnabled = incCb.checked;
        incVal.disabled = !incCb.checked;
        incUnit.disabled = !incCb.checked;
        updatePreview();
      });
      incVal.addEventListener('input', () => { state.incrementValue = Number(incVal.value) || 0; updatePreview(); });
      incUnit.addEventListener('change', () => { state.incrementUnit = incUnit.value; updatePreview(); });
      incLbl.append(incCb, el('span', '', t('Increment between photos:')));
      incRow.append(incLbl, incVal, incUnit);
      panel.append(incRow);

      // Timezone row
      const tzRow = el('div', 'date-edit-row');
      const tzSel = el('select');
      for (const [v, lbl] of [['keep', t('Keep')], ['set', t('Set')], ['clear', t('Clear')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        tzSel.append(o);
      }
      tzSel.value = state.setTimezoneAction;
      const offCtrl = buildOffsetControls(() => state.setTimezoneOffset, v => { state.setTimezoneOffset = v; updatePreview(); });
      offCtrl.wrap.hidden = state.setTimezoneAction !== 'set';
      tzSel.addEventListener('change', () => {
        state.setTimezoneAction = tzSel.value;
        offCtrl.wrap.hidden = state.setTimezoneAction !== 'set';
        updatePreview();
      });
      tzRow.append(labeledField(t('Timezone'), tzSel), offCtrl.wrap);
      panel.append(tzRow);
    } else if (state.mode === 'shift') {
      const datedPhotos = inspected.filter(p => parseLocalDateTime(p.date_taken));
      const useReference = datedPhotos.length > 0 && state.shiftSource === 'reference';

      if (datedPhotos.length > 0) {
        const sourceRow = el('div', 'date-edit-row');
        sourceRow.append(buildSegmented(
          [
            ['manual', t('Manual shift'), t('Manual shift help')],
            ['reference', t('From a reference photo'), t('From a reference photo help')],
          ],
          state.shiftSource,
          val => {
            state.shiftSource = val;
            renderModePanel();
            updatePreview();
          },
        ));
        panel.append(sourceRow);
      }

      if (!useReference) {
        const signSel = el('select', 'date-edit-sign');
        for (const [v, lbl] of [['1', '+'], ['-1', '−']]) {
          const o = el('option', '', lbl);
          o.value = v;
          signSel.append(o);
        }
        signSel.value = String(state.shiftSign);
        signSel.addEventListener('change', () => { state.shiftSign = Number(signSel.value); updatePreview(); });

        const mkNum = (key, label) => {
          const inp = el('input');
          inp.type = 'number';
          inp.min = '0';
          inp.className = 'date-edit-num';
          inp.value = String(state[key]);
          inp.addEventListener('input', () => { state[key] = Math.max(0, Math.trunc(Number(inp.value) || 0)); updatePreview(); });
          return labeledField(label, inp);
        };
        const dateGroup = el('div', 'date-edit-shift-group');
        dateGroup.append(mkNum('shiftYears', t('Years')), mkNum('shiftMonths', t('Months')), mkNum('shiftDays', t('Days')));
        const timeGroup = el('div', 'date-edit-shift-group date-edit-shift-time');
        timeGroup.append(mkNum('shiftHours', t('Hours')), mkNum('shiftMinutes', t('Minutes')), mkNum('shiftSeconds', t('Seconds')));

        const signField = labeledField(t('Direction'), signSel);
        signField.title = t('Direction help');
        const row1 = el('div', 'date-edit-row');
        row1.append(signField, dateGroup, timeGroup);
        panel.append(row1);
      } else {
        const refRow = el('div', 'date-edit-row');
        const refSel = el('select', 'date-edit-ref-select');
        for (const p of datedPhotos) {
          const o = el('option', '', `${p.filename} (${p.date_taken})`);
          o.value = String(p.photo_id);
          refSel.append(o);
        }
        if (!datedPhotos.some(p => p.photo_id === state.refPhotoId)) state.refPhotoId = datedPhotos[0].photo_id;
        refSel.value = String(state.refPhotoId);

        const refDateIn = el('input');
        refDateIn.type = 'date';
        refDateIn.value = state.refNewDate;
        const refTimeIn = el('input');
        refTimeIn.type = 'time';
        refTimeIn.step = '1';
        refTimeIn.value = state.refNewTime;
        const refSummary = el('p', 'date-edit-ref-summary');

        const syncFromRef = () => {
          const refPhoto = datedPhotos.find(p => p.photo_id === state.refPhotoId);
          const fromParts = parseLocalDateTime(refPhoto?.date_taken);
          const toParts = parseLocalDateTime(`${refDateIn.value} ${refTimeIn.value || '00:00:00'}`);
          if (!fromParts || !toParts) return;
          const delta = diffDateTime(fromParts, toParts);
          state.shiftSign = delta.sign;
          state.shiftYears = 0;
          state.shiftMonths = 0;
          state.shiftDays = delta.days;
          state.shiftHours = delta.hours;
          state.shiftMinutes = delta.minutes;
          state.shiftSeconds = delta.seconds;
          refSummary.textContent = formatShiftSummary();
          updatePreview();
        };

        refSel.addEventListener('change', () => {
          state.refPhotoId = Number(refSel.value);
          const p = datedPhotos.find(x => x.photo_id === state.refPhotoId);
          if (p?.date_taken) {
            const [d, tm] = p.date_taken.split(' ');
            state.refNewDate = d;
            state.refNewTime = tm || '12:00:00';
            refDateIn.value = state.refNewDate;
            refTimeIn.value = state.refNewTime;
          }
          syncFromRef();
        });
        refDateIn.addEventListener('input', () => { state.refNewDate = refDateIn.value; syncFromRef(); });
        refTimeIn.addEventListener('input', () => { state.refNewTime = refTimeIn.value; syncFromRef(); });
        refRow.append(labeledField(t('Reference photo'), refSel), labeledField(t('Actual date'), refDateIn), labeledField(t('Actual time'), refTimeIn));
        panel.append(refRow, refSummary);
        syncFromRef();
      }

      const tzRow = el('div', 'date-edit-row');
      const tzSel = el('select');
      for (const [v, lbl] of [['keep', t('Keep')], ['shift', t('Shift too')], ['set', t('Set')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        tzSel.append(o);
      }
      tzSel.value = state.shiftTimezoneAction;
      const offCtrl = buildOffsetControls(() => state.shiftTimezoneOffset, v => { state.shiftTimezoneOffset = v; updatePreview(); });
      offCtrl.wrap.hidden = state.shiftTimezoneAction !== 'set';
      tzSel.addEventListener('change', () => {
        state.shiftTimezoneAction = tzSel.value;
        offCtrl.wrap.hidden = state.shiftTimezoneAction !== 'set';
        updatePreview();
      });
      tzRow.append(labeledField(t('Timezone'), tzSel), offCtrl.wrap);
      panel.append(tzRow);
    } else if (state.mode === 'from_file') {
      const row1 = el('div', 'date-edit-row');
      const srcSel = el('select');
      for (const [v, lbl] of [['modified', t('File modification date')], ['created', t('File creation date')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        srcSel.append(o);
      }
      srcSel.value = state.fileDateSource;
      srcSel.addEventListener('change', () => { state.fileDateSource = srcSel.value; updatePreview(); });

      const onlyLbl = el('label', 'date-edit-check');
      const onlyCb = el('input');
      onlyCb.type = 'checkbox';
      onlyCb.checked = state.onlyUndated;
      onlyCb.addEventListener('change', () => { state.onlyUndated = onlyCb.checked; updatePreview(); });
      onlyLbl.append(onlyCb, el('span', '', t('Only photos without shooting date')));
      row1.append(labeledField(t('Source'), srcSel), onlyLbl);
      panel.append(row1);

      const tzRow = el('div', 'date-edit-row');
      const tzSel = el('select');
      for (const [v, lbl] of [['keep', t('Keep')], ['set', t('Set')], ['clear', t('Clear')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        tzSel.append(o);
      }
      tzSel.value = state.fileTimezoneAction;
      const offCtrl = buildOffsetControls(() => state.fileTimezoneOffset, v => { state.fileTimezoneOffset = v; updatePreview(); });
      offCtrl.wrap.hidden = state.fileTimezoneAction !== 'set';
      tzSel.addEventListener('change', () => {
        state.fileTimezoneAction = tzSel.value;
        offCtrl.wrap.hidden = state.fileTimezoneAction !== 'set';
        updatePreview();
      });
      tzRow.append(labeledField(t('Timezone'), tzSel), offCtrl.wrap);
      panel.append(tzRow);
    } else if (state.mode === 'timezone') {
      const hasMissingOffset = inspected.some(p => !p.date_offset);
      const row1 = el('div', 'date-edit-row');
      const actSel = el('select');
      for (const [v, lbl] of [['set', t('Set')], ['clear', t('Clear')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        actSel.append(o);
      }
      actSel.value = state.tzTargetAction;
      const offCtrl = buildOffsetControls(() => state.tzTargetOffset, v => { state.tzTargetOffset = v; updatePreview(); });
      offCtrl.wrap.hidden = state.tzTargetAction !== 'set';
      row1.append(labeledField(t('Action'), actSel), offCtrl.wrap);
      panel.append(row1);

      const row2 = el('div', 'date-edit-row');
      const instantSeg = buildSegmented(
        [
          ['keep_local', t('Keep displayed time'), t('Keep displayed time help')],
          ['preserve_utc', t('Adjust displayed time'), t('Adjust displayed time help')],
        ],
        state.tzPreserveInstant ? 'preserve_utc' : 'keep_local',
        val => {
          state.tzPreserveInstant = val === 'preserve_utc';
          assumedWrap.hidden = !(state.tzPreserveInstant && state.tzTargetAction === 'set' && hasMissingOffset);
          updatePreview();
        },
      );
      instantSeg.hidden = state.tzTargetAction !== 'set';

      const assumedSel = el('select');
      for (const [v, lbl] of [['local', t('Local computer timezone')], ['+00:00', 'UTC (+00:00)'], ['custom', t('Custom…')]]) {
        const o = el('option', '', lbl);
        o.value = v;
        assumedSel.append(o);
      }
      const isStd = state.tzAssumedSourceOffset === 'local' || state.tzAssumedSourceOffset === '+00:00';
      assumedSel.value = isStd ? state.tzAssumedSourceOffset : 'custom';
      const assumedIn = el('input');
      assumedIn.type = 'text';
      assumedIn.className = 'date-edit-offset';
      assumedIn.placeholder = '+01:00';
      assumedIn.value = isStd ? '' : state.tzAssumedSourceOffset;
      assumedIn.hidden = isStd;
      const assumedWrap = el('div', 'date-edit-row');
      assumedWrap.append(labeledField(t('Assumed timezone if missing'), assumedSel), assumedIn);
      assumedWrap.hidden = !(state.tzPreserveInstant && state.tzTargetAction === 'set' && hasMissingOffset);

      assumedSel.addEventListener('change', () => {
        if (assumedSel.value === 'custom') {
          assumedIn.hidden = false;
          state.tzAssumedSourceOffset = assumedIn.value || localDefault;
          if (!assumedIn.value) assumedIn.value = state.tzAssumedSourceOffset;
        } else {
          assumedIn.hidden = true;
          state.tzAssumedSourceOffset = assumedSel.value;
        }
        updatePreview();
      });
      assumedIn.addEventListener('input', () => { state.tzAssumedSourceOffset = assumedIn.value; updatePreview(); });
      actSel.addEventListener('change', () => {
        state.tzTargetAction = actSel.value;
        offCtrl.wrap.hidden = state.tzTargetAction !== 'set';
        instantSeg.hidden = state.tzTargetAction !== 'set';
        assumedWrap.hidden = !(state.tzPreserveInstant && state.tzTargetAction === 'set' && hasMissingOffset);
        updatePreview();
      });
      row2.append(instantSeg, assumedWrap);
      panel.append(row2);
    }

    modeContainer.replaceChildren(panel);
  }

  function statusBadge(row) {
    if (row.status === 'conflict_shared_sidecar') return { text: t('Shared sidecar conflict'), cls: 'conflict' };
    if (row.status === 'skipped_no_date') return { text: t('Skipped (no date)'), cls: 'skipped' };
    if (row.status === 'skipped_has_date') return { text: t('Skipped (already dated)'), cls: 'skipped' };
    if (row.writeTarget === 'sidecar') return { text: t('Sidecar .xmp'), cls: 'sidecar' };
    return { text: t('In file'), cls: '' };
  }

  function renderPreviewPage() {
    if (!lastPlan) return;
    const { rows } = lastPlan;
    const totalPages = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
    if (page >= totalPages) page = totalPages - 1;
    const slice = rows.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE);
    previewList.replaceChildren(...slice.map(r => {
      const li = el('li', 'date-edit-preview-row');
      const nameEl = el('span', '', r.filename);
      nameEl.title = r.path;
      const oldEl = el('span', 'date-edit-col-old', formatPreviewDate(r.currentDate, r.currentOffset));
      const arrowEl = el('span', 'date-edit-col-arrow', '→');
      const newText = r.status === 'skipped_no_date' || r.status === 'skipped_has_date'
        ? t('Unchanged')
        : formatPreviewDate(r.newDate, r.newOffset);
      const newEl = el('span', `date-edit-col-new ${r.status === 'unchanged' || r.status.startsWith('skipped') ? 'unchanged' : ''} ${r.status === 'conflict_shared_sidecar' ? 'problem' : ''}`.trim(), newText);
      const badgeInfo = statusBadge(r);
      const badgeEl = el('span', `date-edit-badge ${badgeInfo.cls}`.trim(), badgeInfo.text);
      if (r.videoFromMtime) badgeEl.title = t('Video without XMP sidecar: shifted from file modification date');
      li.append(nameEl, oldEl, arrowEl, newEl, badgeEl);
      return li;
    }));
    pager.hidden = totalPages <= 1;
    prevBtn.disabled = page === 0;
    nextBtn.disabled = page >= totalPages - 1;
    pageLabel.textContent = `${page + 1} / ${totalPages}`;
  }

  prevBtn.addEventListener('click', () => { if (page > 0) { page -= 1; renderPreviewPage(); } });
  nextBtn.addEventListener('click', () => { page += 1; renderPreviewPage(); });

  function updatePreview() {
    lastPlan = planDateEdits(inspected, state);
    const { summary, error } = lastPlan;
    const errorMessages = {
      invalid_date: t('Invalid date or time'),
      invalid_shift: t('Invalid shift values'),
      invalid_offset: t('Invalid timezone offset (expected ±HH:MM)'),
    };
    errorBox.hidden = !error;
    errorBox.textContent = error ? (errorMessages[error] || error) : '';

    const parts = [];
    if (summary.changed) parts.push(tp('{count} modified', summary.changed));
    if (summary.unchanged) parts.push(tp('{count} unchanged', summary.unchanged));
    if (summary.skippedNoDate) parts.push(tp('{count} skipped (no date)', summary.skippedNoDate));
    if (summary.skippedHasDate) parts.push(tp('{count} skipped (already dated)', summary.skippedHasDate));
    if (summary.conflicts) parts.push(tp('{count} shared sidecar conflict', summary.conflicts));
    summaryEl.textContent = parts.join(' · ');
    summaryEl.classList.toggle('has-problems', Boolean(error || summary.conflicts > 0));
    applyBtn.disabled = Boolean(error) || summary.changed === 0;
    renderPreviewPage();
  }

  applyBtn.addEventListener('click', () => {
    if (!lastPlan || lastPlan.error) return;
    const changedRows = lastPlan.rows.filter(r => r.status === 'changed');
    if (!changedRows.length) return;
    const items = changedRows.map(r => ({
      photoId: r.photo_id,
      targetDate: r.newDate,
      targetOffset: r.targetOffsetArg === null ? '' : (r.targetOffsetArg !== undefined ? r.targetOffsetArg : (r.newOffset ?? null)),
      writeDigitized: state.writeDigitized,
      writeModify: state.writeModify,
      syncFileMtime: state.syncFileMtime,
    }));
    const snapshots = buildSnapshotMap(inspected, state.syncFileMtime);
    const summaryLabel = MODE_DEFS.find(([id]) => id === state.mode)?.[1] ?? '';
    modal.close();
    executeDateApply({
      items,
      snapshots,
      summaryLabel,
      writeDigitized: state.writeDigitized,
      writeModify: state.writeModify,
      isRestore: false,
    });
  });

  // Lock the mode container height to the tallest tab so switching tabs never shifts the modal.
  function lockModePanelHeight() {
    const savedMode = state.mode;
    let maxHeight = 0;
    for (const [id] of MODE_DEFS) {
      state.mode = id;
      renderModePanel();
      maxHeight = Math.max(maxHeight, modeContainer.offsetHeight);
    }
    state.mode = savedMode;
    if (maxHeight > 0) modeContainer.style.minHeight = `${maxHeight}px`;
  }

  renderCommonOptions();
  lockModePanelHeight();
  renderModePanel();
  updatePreview();
}
