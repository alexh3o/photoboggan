// Shared destination folder picker reused by Import and Resize with independent recents/favorites lists.
import './destination-picker.css';
import { open } from '@tauri-apps/plugin-dialog';
import { readStored, writeStored } from './settings-defaults.js';
import { t, onLanguageChange } from './i18n.js';

const MAX_RECENTS = 5;
const MAX_FAVORITES = 10;
const SVG_NS = 'http://www.w3.org/2000/svg';

function readJsonList(key) {
  try {
    const parsed = JSON.parse(readStored(key) ?? '[]');
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function writeJsonList(key, list) {
  writeStored(key, JSON.stringify(list));
}

function createSvgIcon(shapes) {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('width', '16');
  svg.setAttribute('height', '16');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '2');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  for (const [tag, attrs] of shapes) {
    const el = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
    svg.append(el);
  }
  return svg;
}

function makeActionButton(shapes, extraClass = '') {
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = extraClass ? `icon-button ${extraClass}` : 'icon-button';
  btn.append(createSvgIcon(shapes));
  return btn;
}

function askFavoriteToReplace(favs, createModal) {
  return new Promise(resolve => {
    let chosen = null;
    const modal = createModal({
      title: t('Favorites full (10 max)'),
      cardClass: 'confirm-card',
      onClose: () => resolve(chosen),
    });
    const msg = document.createElement('p');
    msg.className = 'confirm-message';
    msg.textContent = t('Choose a favorite to remove before adding this one:');
    const list = document.createElement('div');
    list.className = 'dest-picker-replace-list';
    const okBtn = document.createElement('button');
    okBtn.type = 'button';
    okBtn.className = 'btn-primary';
    okBtn.textContent = t('OK');
    okBtn.disabled = true;
    let selectedItem = null;
    for (const fav of favs) {
      const row = document.createElement('button');
      row.type = 'button';
      row.className = 'dest-picker-replace-row';
      row.textContent = fav;
      row.addEventListener('click', () => {
        selectedItem = fav;
        okBtn.disabled = false;
        for (const child of list.children) child.classList.toggle('active', child === row);
      });
      list.append(row);
    }
    okBtn.addEventListener('click', () => {
      chosen = selectedItem;
      modal.close();
    });
    const cancelBtn = document.createElement('button');
    cancelBtn.type = 'button';
    cancelBtn.textContent = t('Cancel');
    cancelBtn.addEventListener('click', () => modal.close());
    const actions = document.createElement('div');
    actions.className = 'confirm-actions';
    actions.append(cancelBtn, okBtn);
    modal.body.append(msg, list, actions);
  });
}

function migrateLegacyLastDestination(lastKey, recentKey, legacyLastKey) {
  if (!legacyLastKey) return;
  if ((readStored(lastKey) ?? '').trim()) return;
  const legacy = (readStored(legacyLastKey) ?? '').trim();
  if (!legacy) return;
  writeStored(lastKey, legacy);
  if (readJsonList(recentKey).length === 0) {
    writeJsonList(recentKey, [legacy]);
  }
}

export function createDestinationPicker(options) {
  const {
    container = null,
    lastKey,
    recentKey,
    favoriteKey,
    legacyLastKey = null,
    emptyLabelKey,
    pickTitleKey,
    getDefaultPickPath = null,
    allowReset = false,
    validateAndResolve = null,
    createSubfolder,
    onChange = null,
    dialogs,
  } = options;
  const { createModal, promptDialog, openContextMenuAt } = dialogs;

  migrateLegacyLastDestination(lastKey, recentKey, legacyLastKey);

  let currentPath = null;
  let isValid = false;
  let currentInfo = null;

  const root = document.createElement('div');
  root.className = 'dest-picker';

  const pathEl = document.createElement('div');
  pathEl.className = 'dest-picker-path';

  const actionsEl = document.createElement('div');
  actionsEl.className = 'dest-picker-actions';
  actionsEl.setAttribute('role', 'group');

  const browseBtn = makeActionButton([
    ['path', { d: 'm6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2' }],
  ]);
  const recentBtn = makeActionButton([
    ['circle', { cx: '12', cy: '12', r: '10' }],
    ['polyline', { points: '12 6 12 12 16 14' }],
  ]);
  const favoritesBtn = makeActionButton([
    ['polygon', { points: '12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2' }],
  ]);
  const resetBtn = allowReset
    ? makeActionButton([
      ['path', { d: 'M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8' }],
      ['path', { d: 'M3 3v5h5' }],
    ])
    : null;

  const sepEl = document.createElement('span');
  sepEl.className = 'dest-picker-sep';
  sepEl.setAttribute('role', 'separator');
  sepEl.setAttribute('aria-orientation', 'vertical');

  const favToggleBtn = makeActionButton([
    ['polygon', { points: '10.5 3.5 12.8 8.3 18 9 14.2 12.7 15.1 17.9 10.5 15.4 5.9 17.9 6.8 12.7 3 9 8.2 8.3 10.5 3.5' }],
    ['path', { d: 'M19 3v6' }],
    ['path', { d: 'M16 6h6' }],
  ], 'dest-picker-fav-btn');
  const newSubfolderBtn = makeActionButton([
    ['path', { d: 'M12 10v6' }],
    ['path', { d: 'M9 13h6' }],
    ['path', { d: 'M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z' }],
  ]);

  const leftButtons = resetBtn ? [browseBtn, recentBtn, favoritesBtn, resetBtn] : [browseBtn, recentBtn, favoritesBtn];
  actionsEl.append(...leftButtons, sepEl, favToggleBtn, newSubfolderBtn);
  root.append(pathEl, actionsEl);
  if (container) container.append(root);

  const setBtnLabel = (btn, label) => {
    btn.title = label;
    btn.setAttribute('aria-label', label);
  };

  const refresh = () => {
    const hasValid = isValid && Boolean(currentPath);
    pathEl.textContent = hasValid ? currentPath : t(emptyLabelKey);
    pathEl.title = hasValid ? currentPath : '';

    actionsEl.setAttribute('aria-label', t('Destination'));
    setBtnLabel(browseBtn, t(pickTitleKey));
    setBtnLabel(recentBtn, t('Recent'));
    setBtnLabel(favoritesBtn, t('Favorites'));
    if (resetBtn) {
      setBtnLabel(resetBtn, t('Original folder'));
      resetBtn.disabled = !currentPath;
    }

    const favs = readJsonList(favoriteKey);
    const isFav = hasValid && favs.some(p => p.toLowerCase() === currentPath.toLowerCase());
    favToggleBtn.classList.toggle('is-fav', isFav);
    favToggleBtn.disabled = !hasValid;
    setBtnLabel(favToggleBtn, isFav ? t('Remove from favorites') : t('Add to favorites'));

    newSubfolderBtn.disabled = !hasValid;
    setBtnLabel(newSubfolderBtn, t('New subfolder…'));
  };

  const setPath = async (rawPath, { source = 'programmatic', persistLast = true } = {}) => {
    if (!rawPath) {
      currentPath = null;
      isValid = false;
      currentInfo = null;
      refresh();
      onChange?.({ path: null, valid: false, info: null });
      return true;
    }

    if (validateAndResolve) {
      const res = await validateAndResolve(rawPath, { source });
      if (res && res.accepted === false) return false;
      currentPath = res?.path ?? null;
      isValid = Boolean(res?.valid);
      currentInfo = res?.info ?? null;
    } else {
      currentPath = rawPath;
      isValid = true;
      currentInfo = null;
    }

    if (isValid && currentPath && persistLast) {
      writeStored(lastKey, currentPath);
    }
    refresh();
    onChange?.({ path: currentPath, valid: isValid, info: currentInfo });
    return true;
  };

  const openDropdown = (btn, items) => {
    const rect = btn.getBoundingClientRect();
    openContextMenuAt({ clientX: rect.left, clientY: rect.bottom + 4 }, items);
  };

  browseBtn.addEventListener('click', async () => {
    const defaultPath = (isValid && currentPath) || readStored(lastKey) || getDefaultPickPath?.() || undefined;
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        defaultPath,
        title: t(pickTitleKey),
      });
      if (typeof picked === 'string' && picked) {
        await setPath(picked, { source: 'browse' });
      }
    } catch (error) {
      console.error('Folder selection failed', error);
    }
  });

  recentBtn.addEventListener('click', () => {
    const recents = readJsonList(recentKey);
    const items = recents.length
      ? recents.map(p => ({ label: p, onSelect: () => setPath(p, { source: 'recent' }) }))
      : [{ label: t('No recent destinations'), disabled: true }];
    openDropdown(recentBtn, items);
  });

  favoritesBtn.addEventListener('click', () => {
    const favs = readJsonList(favoriteKey);
    const items = favs.length
      ? favs.map(p => ({ label: p, onSelect: () => setPath(p, { source: 'favorite' }) }))
      : [{ label: t('No favorite destinations'), disabled: true }];
    openDropdown(favoritesBtn, items);
  });

  if (resetBtn) {
    resetBtn.addEventListener('click', () => {
      setPath(null, { source: 'reset' });
    });
  }

  favToggleBtn.addEventListener('click', async () => {
    if (!isValid || !currentPath) return;
    const target = currentPath;
    let favs = readJsonList(favoriteKey);
    const existingIdx = favs.findIndex(p => p.toLowerCase() === target.toLowerCase());
    if (existingIdx >= 0) {
      favs.splice(existingIdx, 1);
      writeJsonList(favoriteKey, favs);
      refresh();
      return;
    }
    if (favs.length >= MAX_FAVORITES) {
      const toRemove = await askFavoriteToReplace(favs, createModal);
      if (!toRemove) return;
      favs = favs.filter(p => p !== toRemove);
    }
    favs.push(target);
    favs.sort((a, b) => a.localeCompare(b));
    writeJsonList(favoriteKey, favs);
    refresh();
  });

  newSubfolderBtn.addEventListener('click', async () => {
    if (!isValid || !currentPath) return;
    const parentPath = currentPath;
    const folderLabel = parentPath.split(/[\\/]/).filter(Boolean).pop() || parentPath;
    await promptDialog({
      title: t('New subfolder'),
      message: t('Name of the new subfolder in {folder}', { folder: folderLabel }),
      inputLabel: t('Subfolder name'),
      confirmLabel: t('Create'),
      cancelLabel: t('Cancel'),
      onSubmit: async name => {
        let createdPath;
        try {
          createdPath = await createSubfolder(parentPath, name);
        } catch (err) {
          return String(err);
        }
        await setPath(createdPath, { source: 'subfolder' });
        return null;
      },
    });
  });

  const recordRecent = (path = currentPath) => {
    if (!path) return;
    const norm = path.toLowerCase();
    const list = readJsonList(recentKey).filter(p => p.toLowerCase() !== norm);
    list.unshift(path);
    writeJsonList(recentKey, list.slice(0, MAX_RECENTS));
    writeStored(lastKey, path);
  };

  refresh();
  const stopLang = onLanguageChange(refresh);

  return {
    element: root,
    getPath: () => currentPath,
    isValid: () => isValid,
    setPath,
    recordRecent,
    refresh,
    destroy: () => stopLang(),
  };
}
