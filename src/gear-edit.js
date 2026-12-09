// Gear & Focal Length Edit dialog: set or clear Camera (Make + Model), Lens, or Focal Length across 1+ photos/videos with autocomplete and Undo.
import './gear-edit.css';
import { invoke } from '@tauri-apps/api/core';
import { t, tp, normalizeSearch } from './i18n.js';
import { createModal, confirmDialog } from './photo-actions.js';
import { createFilterSuggest } from './filter-suggest.js';
import { cameraLabel } from './shooting-filters.js';
import { runLocked, isWriteLocked, failureDetailsAction, formatFailureError } from './metadata-writes.js';
import { pushUndo, hasUndo, undoToastActions, historyToastAction, formatUndoToast, itemKindForPaths, baseName } from './undo.js';

const PAGE_SIZE = 10;

let host = {
  showToast: () => {},
  isBusy: () => false,
  onGearUpdated: () => {},
};

export function initGearEdit(options) {
  host = { ...host, ...options };
}

const el = (tag, className = '', text = '') => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
};

const cleanText = text => String(text ?? '').replace(/[\r\n\0]+/g, ' ').trim();

function parseFocalInput(raw) {
  const trimmed = cleanText(raw).replace(/\s*mm$/i, '').trim();
  if (!trimmed) return { valid: true, formatted: '', raw: '' };
  if (!/^\d+(?:[.,]\d{1,2})?$/.test(trimmed)) return { valid: false };
  const num = Number(trimmed.replace(',', '.'));
  if (!Number.isFinite(num) || num <= 0 || num > 100_000) return { valid: false };
  const rounded = Math.round(num * 100) / 100;
  const numStr = String(rounded);
  return { valid: true, formatted: `${numStr} mm`, raw: numStr };
}

function buildSnapshotMap(kind, inspected, touched = {}) {
  const map = new Map();
  for (const p of inspected) {
    const snap = { photo_id: p.photo_id, path: p.path };
    if (kind === 'lens') {
      snap.lens = p.write_target === 'sidecar' && !p.has_xmp_lens ? '' : p.lens_model;
    } else if (kind === 'focal') {
      snap.focalLength = p.write_target === 'sidecar' && !p.has_xmp_focal ? '' : p.focal_length;
    } else {
      snap.cameraMake = touched.make
        ? (p.write_target === 'sidecar' && !p.has_xmp_make ? '' : p.manufacturer)
        : null;
      snap.cameraModel = touched.model
        ? (p.write_target === 'sidecar' && !p.has_xmp_model ? '' : p.camera_model)
        : null;
    }
    map.set(p.photo_id, snap);
  }
  return map;
}

async function confirmExternalModifications(targets) {
  const check = targets
    .filter(item => item.effective_modified > 0)
    .map(item => ({ path: item.path, expected_effective_modified: item.effective_modified }));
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

const UNDO_KIND = { camera: 'camera_edit', lens: 'lens_edit', focal: 'focal_edit' };

function executeGearApply({ kind, items, snapshots, summaryLabel, isRestore = false }) {
  return new Promise(resolve => {
    runLocked('apply_gear_changes', { items }, items.length, (result, error) => {
      if (!result) {
        host.showToast(t('Metadata update failed: {error}', { error: String(error ?? '') }));
        resolve(false);
        return;
      }
      const updatedAll = [...(result.updated ?? []), ...(result.sibling_updates ?? [])];
      if (updatedAll.length) host.onGearUpdated(updatedAll);

      let undoEntry = null;
      if (!isRestore && (result.updated ?? []).length > 0 && snapshots) {
        const restoreItems = [];
        const verifyTargets = [];
        for (const u of result.updated) {
          const snap = snapshots.get(u.photo_id);
          if (!snap) continue;
          verifyTargets.push({ path: u.path, effective_modified: u.effective_modified });
          restoreItems.push({
            photoId: u.photo_id,
            cameraMake: snap.cameraMake ?? null,
            cameraModel: snap.cameraModel ?? null,
            lens: snap.lens ?? null,
            focalLength: snap.focalLength ?? null,
          });
        }
        if (restoreItems.length > 0) {
          const paths = result.updated.map(u => u.path);
          const meta = {
            kind: UNDO_KIND[kind],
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
              const ok = await executeGearApply({ kind, items: restoreItems, snapshots: null, summaryLabel, isRestore: true });
              if (ok) {
                host.showToast(formatUndoToast(meta), false, hasUndo('common') ? historyToastAction() : null);
              }
            },
          });
        }
      }

      if (!isRestore) {
        const mappedFailures = (result.failed ?? []).map(f => (
          f.error === 'shared_sidecar_gear_conflict' ? { ...f, error: t('Shared sidecar conflict') } : f
        ));
        const messages = [];
        if ((result.updated ?? []).length) {
          messages.push(tp('{count} file updated', result.updated.length));
        }
        if (mappedFailures.length) {
          console.error('Gear update failures', mappedFailures);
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

function createSuggestField({ label, placeholder, ariaLabel, listId, options, emptyText, onChange, onPickItem = null, onEnterSubmit }) {
  const wrap = el('div');
  if (label) wrap.append(el('label', 'gear-edit-field-label', label));
  const row = el('div', 'gear-edit-input-row');
  const inputWrap = el('div', 'gear-edit-input-wrap');
  const input = el('input', 'keyword-input');
  input.type = 'text';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.placeholder = placeholder;
  input.setAttribute('aria-label', ariaLabel);
  const list = el('ul', 'keyword-suggestions below');
  list.id = listId;
  list.setAttribute('role', 'listbox');
  list.hidden = true;
  inputWrap.append(input, list);

  const clearBtn = el('button', 'gear-edit-clear', '×');
  clearBtn.type = 'button';
  clearBtn.title = t('Clear the field');
  clearBtn.setAttribute('aria-label', t('Clear the field'));
  row.append(inputWrap, clearBtn);
  wrap.append(row);

  const suggest = createFilterSuggest({
    input,
    list,
    getOptions: () => options,
    onPick: (value, _exclude, text) => {
      const picked = value ?? text;
      input.value = picked;
      const option = value !== null ? options.find(o => o.value === value) : null;
      onPickItem?.(option, picked);
      onChange(true);
    },
    emptyText,
    showOnEmpty: true,
    clearOnPick: false,
  });

  clearBtn.addEventListener('click', () => {
    input.value = '';
    onChange(true);
    input.focus();
  });
  input.addEventListener('input', () => onChange(true));
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter' && list.hidden && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      onEnterSubmit();
    }
  });

  return { wrap, input, clearBtn, suggest };
}

const KIND_META = {
  camera: { title: 'Edit camera', suggestKind: 'camera', onlyMissing: 'Only files without a camera', emptyText: 'No matching camera' },
  lens: { title: 'Edit lens', suggestKind: 'lens', onlyMissing: 'Only files without a lens', emptyText: 'No matching lens' },
  focal: { title: 'Edit focal length', suggestKind: 'focal', onlyMissing: 'Only files without a focal length', emptyText: 'No matching focal length' },
};

/**
 * Opens the Camera / Lens / Focal Length Edit modal for `targets` (1 or more photos/videos).
 */
export async function openGearEdit(kind, targets) {
  if (!targets?.length || !KIND_META[kind]) return;
  if (isWriteLocked() || host.isBusy()) {
    host.showToast(t('Wait for the running file task to finish.'));
    return;
  }

  const cfg = KIND_META[kind];
  const modal = createModal({
    title: targets.length > 1 ? `${t(cfg.title)} (${tp('{count} file', targets.length)})` : t(cfg.title),
    cardClass: 'gear-edit-card',
    focusSelector: 'button:not([disabled]), input:not([disabled])',
  });
  const loading = el('p', 'date-edit-summary', t('Reading file metadata…'));
  modal.body.append(loading);

  let inspected;
  let suggestions;
  try {
    [inspected, suggestions] = await Promise.all([
      invoke('inspect_photo_gear', { photoIds: targets.map(p => p.id) }),
      invoke('get_gear_suggestions', { kind: cfg.suggestKind }).catch(() => ({ items: [], makes: [] })),
    ]);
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

  const displayCurrent = p => (
    kind === 'camera' ? cameraLabel(p) : kind === 'lens' ? p.lens_model : p.focal_length
  );
  const distinctDisplay = [...new Set(inspected.map(displayCurrent))];
  const allSameDisplay = distinctDisplay.length === 1;

  const panel = el('div', 'gear-edit-panel');
  const currentInfo = el('div', 'gear-edit-current');
  if (allSameDisplay) {
    currentInfo.textContent = distinctDisplay[0]
      ? t('Current value: {value}', { value: distinctDisplay[0] })
      : t('Current value: none');
  } else {
    const nonEmpty = distinctDisplay.filter(Boolean);
    currentInfo.textContent = nonEmpty.length
      ? t('Current value: multiple values ({values})', { values: nonEmpty.slice(0, 3).join(', ') + (nonEmpty.length > 3 ? ', …' : '') })
      : t('Current value: multiple values');
  }
  panel.append(currentInfo);

  const toOptions = list => (list ?? []).map(item => ({
    value: item.name,
    label: item.name,
    count: item.count,
    make: item.make ?? null,
    search: normalizeSearch(item.name),
  }));

  let page = 0;
  let lastPlan = null;
  let onlyWithout = true;
  let makeTouched = false;
  let modelTouched = false;
  let singleTouched = false;

  const triggerSubmit = () => { if (!applyBtn.disabled) applyBtn.click(); };

  let makeField = null;
  let modelField = null;
  let singleField = null;

  if (kind === 'camera') {
    const distinctMakes = [...new Set(inspected.map(p => p.manufacturer))];
    const distinctModels = [...new Set(inspected.map(p => p.camera_model))];
    makeTouched = distinctMakes.length === 1;
    modelTouched = distinctModels.length === 1;

    makeField = createSuggestField({
      label: t('Manufacturer'),
      placeholder: distinctMakes.length === 1 ? t('Manufacturer…') : t('Multiple values'),
      ariaLabel: t('Manufacturer'),
      listId: 'gear-edit-make-suggestions',
      options: toOptions(suggestions?.makes),
      emptyText: 'No matching camera',
      onChange: touched => { if (touched) makeTouched = true; page = 0; refreshPreview(); },
      onEnterSubmit: triggerSubmit,
    });
    modelField = createSuggestField({
      label: t('Camera model'),
      placeholder: distinctModels.length === 1 ? t('Camera model…') : t('Multiple values'),
      ariaLabel: t('Camera model'),
      listId: 'gear-edit-model-suggestions',
      options: toOptions(suggestions?.items),
      emptyText: 'No matching camera',
      onPickItem: option => {
        if (option?.make && (!makeTouched || !makeField.input.value.trim())) {
          makeField.input.value = option.make;
          makeTouched = true;
        }
      },
      onChange: touched => { if (touched) modelTouched = true; page = 0; refreshPreview(); },
      onEnterSubmit: triggerSubmit,
    });
    if (distinctMakes.length === 1) makeField.input.value = distinctMakes[0];
    if (distinctModels.length === 1) modelField.input.value = distinctModels[0];
    panel.append(makeField.wrap, modelField.wrap);
  } else {
    singleField = createSuggestField({
      label: null,
      placeholder: allSameDisplay
        ? t(kind === 'lens' ? 'Lens model…' : 'Focal length (e.g. 50)…')
        : t('Multiple values'),
      ariaLabel: t(kind === 'lens' ? 'Lens model' : 'Focal Length'),
      listId: 'gear-edit-suggestions',
      options: toOptions(suggestions?.items),
      emptyText: cfg.emptyText,
      onChange: touched => { if (touched) singleTouched = true; page = 0; refreshPreview(); },
      onEnterSubmit: triggerSubmit,
    });
    if (allSameDisplay) singleField.input.value = distinctDisplay[0];
    panel.append(singleField.wrap);
  }

  const checkLabel = el('label', 'date-edit-check');
  const checkbox = el('input');
  checkbox.type = 'checkbox';
  checkbox.checked = true;
  checkbox.addEventListener('change', () => {
    onlyWithout = checkbox.checked;
    page = 0;
    refreshPreview();
  });
  checkLabel.append(checkbox, el('span', '', t(cfg.onlyMissing)));
  panel.append(checkLabel);

  const errorBox = el('p', 'date-edit-error');
  errorBox.hidden = true;
  const sidecarNote = el('p', 'gear-edit-note', t('On RAW files or in sidecar-only mode, clearing removes the XMP override and restores the original EXIF value if present.'));
  sidecarNote.hidden = true;
  panel.append(errorBox, sidecarNote);

  const summaryEl = el('p', 'date-edit-summary');
  const previewList = el('ul', 'date-edit-preview');
  const pager = el('div', 'date-edit-pager');
  const prevBtn = el('button', 'date-edit-page-btn', '‹');
  prevBtn.type = 'button';
  prevBtn.setAttribute('aria-label', t('Previous page'));
  const pageLabel = el('span', 'date-edit-page-label');
  const nextBtn = el('button', 'date-edit-page-btn', '›');
  nextBtn.type = 'button';
  nextBtn.setAttribute('aria-label', t('Next page'));
  pager.append(prevBtn, pageLabel, nextBtn);

  const actions = el('div', 'modal-actions date-edit-actions');
  const cancelBtn = el('button', '', t('Cancel'));
  cancelBtn.type = 'button';
  cancelBtn.addEventListener('click', modal.close);
  const applyBtn = el('button', 'btn-primary', t('Apply'));
  applyBtn.type = 'button';
  actions.append(cancelBtn, applyBtn);

  modal.body.replaceChildren(panel, summaryEl, previewList, pager);
  modal.card.append(actions);

  function computeRows() {
    let validationError = '';
    let parsedFocal = { valid: true, formatted: '', raw: '' };
    if (kind === 'focal') {
      parsedFocal = parseFocalInput(singleField.input.value);
      if (!parsedFocal.valid) validationError = t('Enter a positive focal length in mm (e.g. 50 or 24.5).');
    }

    const targetMake = makeField ? cleanText(makeField.input.value) : null;
    const targetModel = modelField ? cleanText(modelField.input.value) : null;
    const targetSingle = singleField ? cleanText(singleField.input.value) : null;

    const rows = inspected.map(p => {
      const oldDisplay = displayCurrent(p);
      const skipped = onlyWithout && Boolean(oldDisplay);
      if (skipped) {
        return { photo: p, skipped: true, unchanged: true, oldDisplay, newDisplay: oldDisplay, item: null, conflict: false };
      }

      if (kind === 'lens') {
        const eff = targetSingle || (p.write_target === 'sidecar' ? (p.exif_lens || '') : '');
        const unchanged = targetSingle === ''
          ? (p.write_target === 'sidecar' ? !p.has_xmp_lens : !p.lens_model)
          : p.lens_model === targetSingle;
        return {
          photo: p, skipped: false, unchanged, oldDisplay, newDisplay: eff,
          item: { photoId: p.photo_id, cameraMake: null, cameraModel: null, lens: targetSingle, focalLength: null },
          sig: targetSingle, conflict: false,
        };
      }

      if (kind === 'focal') {
        if (!parsedFocal.valid) {
          return { photo: p, skipped: false, unchanged: true, oldDisplay, newDisplay: oldDisplay, item: null, conflict: false };
        }
        const eff = parsedFocal.formatted || (p.write_target === 'sidecar' ? (p.exif_focal || '') : '');
        const unchanged = parsedFocal.raw === ''
          ? (p.write_target === 'sidecar' ? !p.has_xmp_focal : !p.focal_length)
          : p.focal_length === parsedFocal.formatted;
        return {
          photo: p, skipped: false, unchanged, oldDisplay, newDisplay: eff,
          item: { photoId: p.photo_id, cameraMake: null, cameraModel: null, lens: null, focalLength: parsedFocal.raw },
          sig: parsedFocal.raw, conflict: false,
        };
      }

      // Camera (Make + Model)
      const sendMake = makeTouched ? targetMake : null;
      const sendModel = modelTouched ? targetModel : null;
      const effMake = sendMake === null ? p.manufacturer : (sendMake || (p.write_target === 'sidecar' ? (p.exif_make || '') : ''));
      const effModel = sendModel === null ? p.camera_model : (sendModel || (p.write_target === 'sidecar' ? (p.exif_model || '') : ''));
      const newDisplay = cameraLabel({ manufacturer: effMake, camera_model: effModel });
      const makeSame = sendMake === null || (sendMake === '' ? (p.write_target === 'sidecar' ? !p.has_xmp_make : !p.manufacturer) : p.manufacturer === sendMake);
      const modelSame = sendModel === null || (sendModel === '' ? (p.write_target === 'sidecar' ? !p.has_xmp_model : !p.camera_model) : p.camera_model === sendModel);
      const unchanged = makeSame && modelSame;
      return {
        photo: p, skipped: false, unchanged, oldDisplay, newDisplay,
        item: { photoId: p.photo_id, cameraMake: sendMake, cameraModel: sendModel, lens: null, focalLength: null },
        sig: `${sendMake ?? '\0'}|${sendModel ?? '\0'}`, conflict: false,
      };
    });

    const bySidecar = new Map();
    for (const r of rows) {
      if (r.skipped || r.unchanged || r.photo.write_target !== 'sidecar' || !r.photo.sidecar_key) continue;
      const list = bySidecar.get(r.photo.sidecar_key) ?? [];
      list.push(r);
      bySidecar.set(r.photo.sidecar_key, list);
    }
    let hasConflicts = false;
    for (const list of bySidecar.values()) {
      const first = list[0].sig;
      if (list.some(r => r.sig !== first)) {
        hasConflicts = true;
        for (const r of list) r.conflict = true;
      }
    }

    const clearingSidecarExif = rows.some(r => !r.skipped && !r.unchanged && r.photo.write_target === 'sidecar' && (
      (kind === 'lens' && targetSingle === '' && Boolean(r.photo.exif_lens))
      || (kind === 'focal' && parsedFocal.raw === '' && Boolean(r.photo.exif_focal))
      || (kind === 'camera' && ((makeTouched && targetMake === '' && Boolean(r.photo.exif_make)) || (modelTouched && targetModel === '' && Boolean(r.photo.exif_model))))
    ));

    const summaryLabel = kind === 'camera'
      ? cameraLabel({ manufacturer: makeTouched ? targetMake : '', camera_model: modelTouched ? targetModel : '' })
      : kind === 'focal' ? parsedFocal.formatted : targetSingle;

    return { rows, hasConflicts, validationError, clearingSidecarExif, summaryLabel };
  }

  function refreshPreview() {
    if (makeField) makeField.clearBtn.disabled = makeField.input.value === '';
    if (modelField) modelField.clearBtn.disabled = modelField.input.value === '';
    if (singleField) singleField.clearBtn.disabled = singleField.input.value === '';

    const plan = computeRows();
    lastPlan = plan;

    errorBox.textContent = plan.validationError;
    errorBox.hidden = !plan.validationError;
    sidecarNote.hidden = !plan.clearingSidecarExif;

    const toChange = plan.rows.filter(r => !r.skipped && !r.unchanged && !r.conflict);
    const totalPages = Math.max(1, Math.ceil(plan.rows.length / PAGE_SIZE));
    page = Math.min(page, totalPages - 1);
    const start = page * PAGE_SIZE;
    const slice = plan.rows.slice(start, start + PAGE_SIZE);

    previewList.replaceChildren(...slice.map(r => {
      const li = el('li', 'date-edit-preview-row');
      const nameSpan = el('span', '', r.photo.filename);
      nameSpan.title = r.photo.path;
      const oldSpan = el('span', 'date-edit-col-old', r.oldDisplay || '-');
      oldSpan.title = r.oldDisplay || '-';
      const arrow = el('span', 'date-edit-col-arrow', '→');
      const newText = r.skipped ? t('skipped') : (r.newDisplay || '-');
      const newCls = r.conflict
        ? 'date-edit-col-new problem'
        : (r.skipped || r.unchanged ? 'date-edit-col-new unchanged' : 'date-edit-col-new');
      const newSpan = el('span', newCls, newText);
      newSpan.title = newText;

      const badgeText = r.conflict
        ? t('Conflict')
        : r.skipped
          ? t('Skipped')
          : r.unchanged
            ? t('Unchanged')
            : r.photo.write_target === 'sidecar'
              ? t('Sidecar')
              : '';
      const badgeCls = r.conflict
        ? 'date-edit-badge conflict'
        : (r.skipped || r.unchanged ? 'date-edit-badge skipped' : 'date-edit-badge sidecar');
      const badge = badgeText ? el('span', badgeCls, badgeText) : el('span', '');
      li.append(nameSpan, oldSpan, arrow, newSpan, badge);
      return li;
    }));

    pager.hidden = totalPages <= 1;
    pageLabel.textContent = `${page + 1} / ${totalPages}`;
    prevBtn.disabled = page === 0;
    nextBtn.disabled = page >= totalPages - 1;

    const unchangedCount = plan.rows.filter(r => r.skipped || r.unchanged).length;
    const parts = [tp('{count} file to update', toChange.length)];
    if (unchangedCount > 0) parts.push(tp('{count} unchanged', unchangedCount));
    summaryEl.textContent = parts.join(' · ');
    summaryEl.classList.toggle('has-problems', plan.hasConflicts);
    applyBtn.disabled = Boolean(plan.validationError) || toChange.length === 0 || plan.hasConflicts;
  }

  prevBtn.addEventListener('click', () => { if (page > 0) { page -= 1; refreshPreview(); } });
  nextBtn.addEventListener('click', () => { page += 1; refreshPreview(); });

  applyBtn.addEventListener('click', () => {
    if (!lastPlan || applyBtn.disabled) return;
    const items = lastPlan.rows.filter(r => !r.skipped && !r.unchanged && !r.conflict && r.item).map(r => r.item);
    if (!items.length) return;
    const snapshots = buildSnapshotMap(kind, inspected, { make: makeTouched, model: modelTouched });
    const summaryLabel = lastPlan.summaryLabel;
    modal.close();
    executeGearApply({ kind, items, snapshots, summaryLabel });
  });

  refreshPreview();
  const focusTarget = makeField ? modelField : singleField;
  focusTarget.input.focus();
  if (focusTarget.input.value) {
    focusTarget.input.select();
    focusTarget.suggest.close();
  }
}
