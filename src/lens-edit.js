// Lens Edit dialog: set or clear lens model across 1 or more photos/videos with catalogue autocomplete and session Undo.
import './lens-edit.css';
import { invoke } from '@tauri-apps/api/core';
import { t, tp, normalizeSearch } from './i18n.js';
import { createModal, confirmDialog } from './photo-actions.js';
import { createFilterSuggest } from './filter-suggest.js';
import { runLocked, isWriteLocked, failureDetailsAction, formatFailureError } from './metadata-writes.js';
import { pushUndo, hasUndo, undoToastActions, historyToastAction, formatUndoToast, itemKindForPaths, baseName } from './undo.js';

const PAGE_SIZE = 10;

let host = {
  showToast: () => {},
  isBusy: () => false,
  onLensesUpdated: () => {},
};

export function initLensEdit(options) {
  host = { ...host, ...options };
}

const el = (tag, className = '', text = '') => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
};

const cleanLensText = text => String(text ?? '').replace(/[\r\n\0]+/g, ' ').trim();

function buildSnapshotMap(inspected) {
  const map = new Map();
  for (const p of inspected) {
    // On sidecar targets without any prior XMP lens, Undo removes the newly added XMP tags so EXIF fallback returns.
    const restoreLens = p.write_target === 'sidecar' && !p.has_xmp_lens ? '' : p.lens_model;
    map.set(p.photo_id, {
      photo_id: p.photo_id,
      path: p.path,
      restoreLens,
    });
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

function executeLensApply({ items, snapshots, summaryLabel, isRestore = false }) {
  return new Promise(resolve => {
    runLocked('apply_lens_changes', { items }, items.length, (result, error) => {
      if (!result) {
        host.showToast(t('Lens update failed: {error}', { error: String(error ?? '') }));
        resolve(false);
        return;
      }
      const updatedAll = [...(result.updated ?? []), ...(result.sibling_updates ?? [])];
      if (updatedAll.length) host.onLensesUpdated(updatedAll);

      let undoEntry = null;
      if (!isRestore && (result.updated ?? []).length > 0 && snapshots) {
        const restoreItems = [];
        const verifyTargets = [];
        for (const u of result.updated) {
          const snap = snapshots.get(u.photo_id);
          if (!snap) continue;
          verifyTargets.push({ path: u.path, effective_modified: u.effective_modified });
          restoreItems.push({ photoId: u.photo_id, lens: snap.restoreLens });
        }
        if (restoreItems.length > 0) {
          const paths = result.updated.map(u => u.path);
          const meta = {
            kind: 'lens_edit',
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
              const ok = await executeLensApply({ items: restoreItems, snapshots: null, summaryLabel, isRestore: true });
              if (ok) {
                host.showToast(formatUndoToast(meta), false, hasUndo('common') ? historyToastAction() : null);
              }
            },
          });
        }
      }

      if (!isRestore) {
        const mappedFailures = (result.failed ?? []).map(f => (
          f.error === 'shared_sidecar_lens_conflict' ? { ...f, error: t('Shared sidecar conflict') } : f
        ));
        const messages = [];
        if ((result.updated ?? []).length) {
          messages.push(tp('{count} file updated', result.updated.length));
        }
        if (mappedFailures.length) {
          console.error('Lens update failures', mappedFailures);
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

function planLensRows(inspected, targetLens, onlyWithoutLens) {
  const rawRows = inspected.map(p => {
    const skipped = onlyWithoutLens && Boolean(p.lens_model);
    if (skipped) {
      return { photo: p, skipped: true, unchanged: true, effectiveNew: p.lens_model, targetLens: p.lens_model, conflict: false };
    }
    const effectiveNew = targetLens || (p.write_target === 'sidecar' ? (p.exif_lens || '') : '');
    const unchanged = targetLens === ''
      ? (p.write_target === 'sidecar' ? !p.has_xmp_lens : !p.lens_model)
      : p.lens_model === targetLens;
    return { photo: p, skipped: false, unchanged, effectiveNew, targetLens, conflict: false };
  });

  // Detect shared-sidecar conflicts (should not happen when applying one value, but kept consistent).
  const bySidecar = new Map();
  for (const row of rawRows) {
    if (row.skipped || row.unchanged || row.photo.write_target !== 'sidecar' || !row.photo.sidecar_key) continue;
    const list = bySidecar.get(row.photo.sidecar_key) ?? [];
    list.push(row);
    bySidecar.set(row.photo.sidecar_key, list);
  }
  let hasConflicts = false;
  for (const list of bySidecar.values()) {
    const first = list[0].targetLens;
    if (list.some(r => r.targetLens !== first)) {
      hasConflicts = true;
      for (const r of list) r.conflict = true;
    }
  }
  return { rows: rawRows, hasConflicts };
}

/**
 * Opens the Lens Edit modal for `targets` (1 or more photos/videos).
 */
export async function openLensEdit(targets) {
  if (!targets?.length) return;
  if (isWriteLocked() || host.isBusy()) {
    host.showToast(t('Wait for the running file task to finish.'));
    return;
  }

  const modal = createModal({
    title: targets.length > 1
      ? `${t('Edit lens')} (${tp('{count} file', targets.length)})`
      : t('Edit lens'),
    cardClass: 'lens-edit-card',
    focusSelector: 'button:not([disabled]), input:not([disabled])',
  });
  const loading = el('p', 'date-edit-summary', t('Reading file metadata…'));
  modal.body.append(loading);

  let inspected;
  let lensCounts;
  try {
    [inspected, lensCounts] = await Promise.all([
      invoke('inspect_photo_lenses', { photoIds: targets.map(p => p.id) }),
      invoke('get_lenses').catch(() => []),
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

  const distinct = [...new Set(inspected.map(p => p.lens_model))];
  const allSame = distinct.length === 1;
  const commonLens = allSame ? distinct[0] : '';
  const isMixed = !allSame && inspected.some(p => !p.lens_model) && inspected.some(p => Boolean(p.lens_model));

  const panel = el('div', 'lens-edit-panel');
  const currentInfo = el('div', 'lens-edit-current');
  if (allSame) {
    currentInfo.textContent = commonLens
      ? t('Current lens: {lens}', { lens: commonLens })
      : t('Current lens: none');
  } else {
    const nonEmpty = distinct.filter(Boolean);
    currentInfo.textContent = nonEmpty.length
      ? t('Current lens: multiple values ({values})', { values: nonEmpty.slice(0, 3).join(', ') + (nonEmpty.length > 3 ? ', …' : '') })
      : t('Current lens: multiple values');
  }

  const inputRow = el('div', 'lens-edit-input-row');
  const inputWrap = el('div', 'lens-edit-input-wrap');
  const input = el('input', 'keyword-input');
  input.type = 'text';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.placeholder = allSame ? t('Lens model…') : t('Multiple values');
  input.setAttribute('aria-label', t('Lens model'));
  const suggestionsList = el('ul', 'keyword-suggestions below');
  suggestionsList.id = 'lens-edit-suggestions';
  suggestionsList.setAttribute('role', 'listbox');
  suggestionsList.hidden = true;
  inputWrap.append(input, suggestionsList);

  const clearBtn = el('button', 'lens-edit-clear', '×');
  clearBtn.type = 'button';
  clearBtn.title = t('Clear the field');
  clearBtn.setAttribute('aria-label', t('Clear the field'));
  inputRow.append(inputWrap, clearBtn);

  panel.append(currentInfo, inputRow);

  let onlyWithoutLens = false;
  if (isMixed) {
    const checkLabel = el('label', 'date-edit-check');
    const checkbox = el('input');
    checkbox.type = 'checkbox';
    checkbox.checked = false;
    checkbox.addEventListener('change', () => {
      onlyWithoutLens = checkbox.checked;
      page = 0;
      refreshPreview();
    });
    checkLabel.append(checkbox, el('span', '', t('Only files without a lens')));
    panel.append(checkLabel);
  }

  const sidecarNote = el('p', 'lens-edit-note', t('On RAW files or in sidecar-only mode, clearing removes the XMP override and restores the original EXIF lens if present.'));
  sidecarNote.hidden = true;
  panel.append(sidecarNote);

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

  let page = 0;
  let lastPlan = null;

  const options = (lensCounts ?? []).map(item => ({
    value: item.name,
    label: item.name,
    count: item.count,
    search: normalizeSearch(item.name),
  }));

  const suggest = createFilterSuggest({
    input,
    list: suggestionsList,
    getOptions: () => options,
    onPick: (value, _exclude, text) => {
      input.value = value ?? text;
      page = 0;
      refreshPreview();
    },
    emptyText: 'No matching lens',
    showOnEmpty: true,
    clearOnPick: false,
  });

  function refreshPreview() {
    const targetLens = cleanLensText(input.value);
    clearBtn.disabled = input.value === '';
    const plan = planLensRows(inspected, targetLens, onlyWithoutLens);
    lastPlan = plan;

    const toChange = plan.rows.filter(r => !r.skipped && !r.unchanged && !r.conflict);
    const hasSidecarRevert = targetLens === '' && plan.rows.some(r => !r.skipped && !r.unchanged && r.photo.write_target === 'sidecar' && Boolean(r.photo.exif_lens));
    sidecarNote.hidden = !hasSidecarRevert;

    const totalPages = Math.max(1, Math.ceil(plan.rows.length / PAGE_SIZE));
    page = Math.min(page, totalPages - 1);
    const start = page * PAGE_SIZE;
    const slice = plan.rows.slice(start, start + PAGE_SIZE);

    previewList.replaceChildren(...slice.map(r => {
      const li = el('li', 'date-edit-preview-row');
      const nameSpan = el('span', '', r.photo.filename);
      nameSpan.title = r.photo.path;
      const oldSpan = el('span', 'date-edit-col-old', r.photo.lens_model || '-');
      oldSpan.title = r.photo.lens_model || '-';
      const arrow = el('span', 'date-edit-col-arrow', '→');
      const newText = r.skipped ? t('skipped') : (r.effectiveNew || '-');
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
    applyBtn.disabled = toChange.length === 0 || plan.hasConflicts;
  }

  prevBtn.addEventListener('click', () => { if (page > 0) { page -= 1; refreshPreview(); } });
  nextBtn.addEventListener('click', () => { page += 1; refreshPreview(); });

  clearBtn.addEventListener('click', () => {
    input.value = '';
    page = 0;
    refreshPreview();
    input.focus();
  });

  input.addEventListener('input', () => {
    page = 0;
    refreshPreview();
  });

  input.addEventListener('keydown', event => {
    if (event.key === 'Enter' && suggestionsList.hidden && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      if (!applyBtn.disabled) applyBtn.click();
    }
  });

  applyBtn.addEventListener('click', () => {
    if (!lastPlan || applyBtn.disabled) return;
    const targetLens = cleanLensText(input.value);
    const items = lastPlan.rows
      .filter(r => !r.skipped && !r.unchanged && !r.conflict)
      .map(r => ({ photoId: r.photo.photo_id, lens: targetLens }));
    if (!items.length) return;
    const snapshots = buildSnapshotMap(inspected);
    modal.close();
    executeLensApply({ items, snapshots, summaryLabel: targetLens });
  });

  refreshPreview();
  if (commonLens) {
    input.value = commonLens;
    refreshPreview();
    input.focus();
    input.select();
    suggest.close();
  } else {
    input.focus();
  }
}
