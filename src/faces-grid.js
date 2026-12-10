// Vue Visages (lot 3) : grille virtuelle des visages des photos affichées, à la place de la grille des photos (spec §9.3).
// - Vignettes carrées découpées dans les miniatures en cache (CSS), regroupées : à valider (par personne proposée), par personne, inconnus,
//   filtrés, ignorés. Le filtre par statut n'existe que dans cette vue.
// - Sélection : clic, Ctrl + clic, Maj + clic ; Ctrl + A tout sélectionner, Échap tout désélectionner. Double-clic : photo en plein écran.
// - Actions : Valider (Entrée), Nommer… (ou taper directement le nom sur les visages sélectionnés), Inconnu, Ignorer, Ne plus ignorer,
//   N'est pas un visage (fausse détection : comme Ignorer, jamais écrit ni reproposé au rescan) et C'est un visage.
//   Après chaque action, les autres visages sont réattribués (sans ONNX).
// - Les actions changent la base ; les visages modifiés attendent d'être écrits dans les fichiers (zones et mots-clés des personnes) :
//   bouton « Écrire dans les fichiers » ou Ctrl + Entrée (metadata-writes.js), « Appliquer » du panneau de droite, ou fermeture de l'application.
// - La sélection de visages devient la sélection des photos : les panneaux de droite (Mots-clés, Description) visent leurs photos.

import { invoke } from '@tauri-apps/api/core';
import { t, tp, labelWithColon, onLanguageChange } from './i18n.js';
import { faceCropStyle, orientRect, getPersonCover, fillAvatar, refreshFaces, getPendingFaceWriteCount, getPendingFaceWritePhotoIds, getPersonFilterIds, promptPersonName, faceNameErrorMessage, clearAutoFaceWrites } from './faces-panel.js';
import { applyPending, isWriteLocked, onLockChange, choiceDialog } from './metadata-writes.js';
import { DEFAULTS, readChoice, readNumber, writeStored } from './settings-defaults.js';
import { RAW_EXTENSIONS, HEIF_EXTENSIONS } from './format-filters.js';
import { pushUndo, runUndo, hasUndo, clearUndo, dropFaceUndoFromCommon, undoToastActions, historyToastAction, formatUndoToast, buildFaceBreakdown } from './undo.js';

const STATUSES_STORAGE_KEY = 'facesViewStatuses';
// Statuts dans l'ordre d'affichage des groupes, avec la clé de traduction de leur nom.
const STATUSES = [
  { id: 'suggested', label: 'To confirm' },
  { id: 'auto', label: 'Automatic', chip: 'Auto' },
  { id: 'confirmed', label: 'Confirmed' },
  { id: 'unknown', label: 'Unknown faces', chip: 'Unknowns' },
  { id: 'filtered', label: 'Filtered' },
  { id: 'ignored', label: 'Ignored' },
  { id: 'not_face', label: 'Not faces', chip: 'Faces' }, // pastille courte, affichée barrée (voir faces.css) ; l'infobulle porte le nom complet
];
const DEFAULT_STATUSES = ['suggested', 'auto', 'confirmed', 'unknown'];
// Dimensions des vignettes : lues dans le CSS (variables de .faces-view, voir faces.css) à chaque reconstruction.
let TILE = 120; // côté d'une vignette carrée (px)
let BAR = 0; // largeur de la bande d'état, à gauche de chaque ligne (px)
let GAP = 0; // espacement entre vignettes (px)
let SEPARATOR_HEIGHT = 40; // hauteur d'un titre de groupe (px) : lue dans --face-separator-height (faces.css, en rem)
const SIDE_MARGIN = 8;

let host = null; // fonctions fournies par main.js (voir initFacesGrid)
let open = false;
let visibleStatuses = loadStatuses();
let faces = []; // visages des photos affichées (get_faces_for_photos)
let shown = []; // visages retenus par le filtre, dans l'ordre d'affichage
let layout = []; // { kind: 'separator' | 'face', x, y, label?, index? }
let contentHeight = 0;
let selected = new Set(); // identifiants de visages
let anchorId = null; // identifiant du dernier visage cliqué (sélection Maj + clic) : un indice changerait de visage à chaque reconstruction
let selectionOrder = []; // identifiants dans l'ordre où ils ont été sélectionnés (le dernier sert à placer la barre d'actions verticale)
let verticalBar = false; // plus de MAX_COLUMNS_BOTTOM_BAR vignettes en largeur : barre d'actions verticale à droite (voir rebuild)
let faceRows = new Map(); // identifiant de visage -> ordonnée (px) de sa ligne dans la grille
const MAX_COLUMNS_BOTTOM_BAR = 5;
let BAR_RESERVE = 0; // largeur réservée à droite de la grille pour la barre verticale (px), lue dans --face-bar-reserve
let loadToken = 0;
// Regroupement des inconnus (DBSCAN, « Regrouper les inconnus ») : identifiant de visage -> numéro de groupe (1 = le plus grand) ; null = non regroupés.
// Gardé tant que la vue reste ouverte (les visages nommés en sortent d'eux-mêmes) ; un second clic sur le bouton l'annule.
let clusters = null;
let groupKeyOf = new Map(); // identifiant de visage -> clé de son groupe affiché
let layoutSeparators = []; // titres de `layout`, dans l'ordre (parcourus à chaque défilement par les titres collants)
let sectionKeyOf = new Map(); // identifiant de visage -> section regroupant plusieurs groupes (inconnus regroupés), ou null
// « Visages en attente » : la vue montre les visages à écrire de toute la photothèque (au lieu de ceux des photos affichées).
let pendingMode = false;
// Filtre par origine : visages détectés, importés des fichiers, dessinés à la main.
const ORIGINS = [
  { id: 'detected', label: 'Detected' },
  { id: 'imported', label: 'Imported' },
  { id: 'manual', label: 'Manual' },
];
const ORIGINS_STORAGE_KEY = 'facesViewOrigins';
let visibleOrigins = loadOrigins();

// Order of the faces inside a group: "grid" (as the photos of the main grid) or "score" (most similar first).
const SORT_STORAGE_KEY = 'facesViewSort';
let sortMode = readChoice(SORT_STORAGE_KEY, ['grid', 'score']);

// Same icon as the Sort button of the toolbar.
const SORT_ICON = '<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="preview-icon"><path d="m21 16-4 4-4-4"/><path d="M17 20V4"/><path d="m3 8 4-4 4 4"/><path d="M7 4v16"/></svg>';

// Icon, "Sort:" prefix (shown only with "Show all labels", see faces.css) and the current mode. Both modes are laid out in the same grid cell,
// the inactive one invisible: the button always has the width of the longer one and does not change size on click.
// Also used by the content search banner (main.js): same button, same "Grid" / "Score" choice.
export function fillSortButton(button, sortMode) {
  const prefix = document.createElement('span');
  prefix.className = 'faces-sort-prefix';
  prefix.textContent = labelWithColon('Sort');
  const values = document.createElement('span');
  values.className = 'faces-sort-values';
  for (const [mode, label] of [['grid', 'Grid'], ['score', 'Score']]) {
    const option = document.createElement('span');
    option.className = `faces-sort-option${mode === sortMode ? ' current' : ''}`;
    option.textContent = t(label);
    values.append(option);
  }
  button.innerHTML = SORT_ICON;
  button.append(prefix, values);
}
function renderSortButton() {
  fillSortButton(document.getElementById('btn-faces-sort'), sortMode);
}
const renderedNodes = new Map(); // clé de l'élément de layout -> nœud
const thumbnailInfo = new Map(); // chemin de la photo -> Promise<{ url, width, height } | null>

// On-the-fly RAM-only high-res face crop cache & prioritized per-photo queue (lives until Faces view closes).
const MIN_RES_STORAGE_KEY = 'faceReviewMinResolution';
const ALLOWED_MIN_RESOLUTIONS = [0, 64, 96, 120];
const JPEG_EXTENSIONS = new Set(['jpg', 'jpeg', 'jfif']);
const HD_CROP_LRU_MAX = 1500;
const HD_CROP_MAX_CONCURRENT = 2;
const HD_CROP_SCROLL_DEBOUNCE_MS = 100;
let minCropResolution = loadMinCropResolution();
const hdCropCache = new Map(); // `${faceId}:${orientation}` -> objectUrl
const hdCropQueue = new Map(); // photoId -> { photoId, path, orientation, photoWidth, photoHeight, thumbWidth, thumbHeight, isHeic, y }
const hdCropInFlight = new Set(); // photoId
const hdCropNoGain = new Set(); // `${faceId}:${orientation}`
let hdCropSession = 0;
let hdCropDebounceTimer = null;
let shownIds = new Set();

function loadMinCropResolution() {
  const value = readNumber(MIN_RES_STORAGE_KEY, 0, 120);
  return ALLOWED_MIN_RESOLUTIONS.includes(value) ? value : DEFAULTS.faceReviewMinResolution;
}

function hdCropFormatKind(path) {
  const ext = (path || '').split('.').pop()?.toLowerCase();
  if (JPEG_EXTENSIONS.has(ext)) return 'jpeg';
  if (RAW_EXTENSIONS.has(ext)) return 'raw';
  if (HEIF_EXTENSIONS.has(ext)) return 'heic';
  return null;
}

const hdCropKey = face => `${face.id}:${face.orientation}`;

function cropSideInImage(face, orientation, imgW, imgH) {
  const rect = orientRect(face, orientation);
  return Math.min(Math.max(rect.w * imgW, rect.h * imgH) * 1.3, imgW, imgH);
}

function origCropSide(face) {
  if (face.photo_width > 0 && face.photo_height > 0) {
    return Math.min(Math.max(face.w * face.photo_width, face.h * face.photo_height) * 1.3, face.photo_width, face.photo_height);
  }
  return Infinity;
}

function getHdCropCached(key) {
  const url = hdCropCache.get(key);
  if (!url) return null;
  hdCropCache.delete(key);
  hdCropCache.set(key, url);
  return url;
}

function setHdCropCached(key, url) {
  if (hdCropCache.has(key)) {
    const old = hdCropCache.get(key);
    if (old && old !== url) URL.revokeObjectURL(old);
    hdCropCache.delete(key);
  } else if (hdCropCache.size >= HD_CROP_LRU_MAX) {
    const oldestKey = hdCropCache.keys().next().value;
    const oldestUrl = hdCropCache.get(oldestKey);
    hdCropCache.delete(oldestKey);
    if (oldestUrl) URL.revokeObjectURL(oldestUrl);
  }
  hdCropCache.set(key, url);
}

function clearHdCropCache() {
  hdCropSession += 1;
  if (hdCropDebounceTimer !== null) {
    clearTimeout(hdCropDebounceTimer);
    hdCropDebounceTimer = null;
  }
  for (const url of hdCropCache.values()) URL.revokeObjectURL(url);
  hdCropCache.clear();
  hdCropQueue.clear();
  hdCropInFlight.clear();
  hdCropNoGain.clear();
}

function scheduleHdCropPump() {
  if (hdCropDebounceTimer !== null) clearTimeout(hdCropDebounceTimer);
  hdCropDebounceTimer = setTimeout(() => {
    hdCropDebounceTimer = null;
    pumpHdCropQueue();
  }, HD_CROP_SCROLL_DEBOUNCE_MS);
}

function applyHdCropToElement(element, url) {
  element.style.backgroundImage = `url("${url}")`;
  element.style.backgroundSize = 'cover';
  element.style.backgroundPosition = 'center';
}

function pumpHdCropQueue() {
  if (!open || minCropResolution <= 0) return;
  const visiblePhotoIds = new Set();
  for (const [key, node] of renderedNodes) {
    if (!key.startsWith('f:') || !node.isConnected) continue;
    if (node.dataset.thumbReady !== '1') return; // wait until every visible cached photo thumbnail is displayed
    if (node.dataset.photoId) visiblePhotoIds.add(Number(node.dataset.photoId));
  }
  for (const photoId of hdCropQueue.keys()) {
    if (!visiblePhotoIds.has(photoId)) hdCropQueue.delete(photoId);
  }
  const area = scroller();
  const viewportCenter = area ? area.scrollTop + area.clientHeight / 2 : 0;

  while (hdCropInFlight.size < HD_CROP_MAX_CONCURRENT && hdCropQueue.size > 0) {
    let bestJob = null;
    let bestPriority = Infinity;
    let bestThumbSide = Infinity;
    let bestDist = Infinity;
    for (const job of hdCropQueue.values()) {
      const priority = job.isHeic ? 1 : 0; // HEIC always queued strictly after JPEG and RAW
      const dist = Math.abs(job.y - viewportCenter);
      if (
        priority < bestPriority
        || (priority === bestPriority && (job.minThumbSide < bestThumbSide || (job.minThumbSide === bestThumbSide && dist < bestDist)))
      ) {
        bestPriority = priority;
        bestThumbSide = job.minThumbSide;
        bestDist = dist;
        bestJob = job;
      }
    }
    if (!bestJob) break;
    hdCropQueue.delete(bestJob.photoId);

    const specs = [];
    for (const f of faces) {
      if (f.photo_id !== bestJob.photoId) continue;
      const key = hdCropKey(f);
      if (hdCropCache.has(key) || hdCropNoGain.has(key)) continue;
      const thumbSide = cropSideInImage(f, bestJob.orientation, bestJob.thumbWidth, bestJob.thumbHeight);
      if (!(thumbSide < minCropResolution)) continue;
      if (!(origCropSide(f) > thumbSide * 1.1)) continue;
      specs.push({
        id: f.id,
        x: f.x,
        y: f.y,
        w: f.w,
        h: f.h,
        active: shownIds.has(f.id),
        minUsefulSide: Math.round(thumbSide),
      });
    }
    if (!specs.some(spec => spec.active)) continue;

    hdCropInFlight.add(bestJob.photoId);
    const session = hdCropSession;
    const outputSide = Math.min(240, Math.max(120, Math.round(TILE * Math.min(window.devicePixelRatio || 1, 2))));
    invoke('render_face_crops', {
      sourcePath: bestJob.path,
      orientation: bestJob.orientation,
      photoWidth: bestJob.photoWidth,
      photoHeight: bestJob.photoHeight,
      outputSide,
      faces: specs,
    })
      .then(bytes => {
        if (!open || session !== hdCropSession || minCropResolution <= 0) return;
        const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
        const view = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
        const returnedIds = new Set();
        let offset = 0;
        while (offset + 12 <= u8.byteLength) {
          const faceId = Number(view.getBigInt64(offset, true));
          const len = view.getUint32(offset + 8, true);
          offset += 12;
          if (offset + len > u8.byteLength) break;
          const slice = u8.subarray(offset, offset + len);
          offset += len;
          returnedIds.add(faceId);
          const url = URL.createObjectURL(new Blob([slice], { type: 'image/jpeg' }));
          setHdCropCached(`${faceId}:${bestJob.orientation}`, url);
          const tileNode = renderedNodes.get(`f:${faceId}`);
          const imgEl = tileNode?.querySelector('.face-tile-image');
          if (imgEl && imgEl.isConnected) applyHdCropToElement(imgEl, url);
        }
        for (const spec of specs) {
          if (spec.active && !returnedIds.has(spec.id)) hdCropNoGain.add(`${spec.id}:${bestJob.orientation}`);
        }
      })
      .catch(() => {
        for (const spec of specs) {
          if (spec.active) hdCropNoGain.add(`${spec.id}:${bestJob.orientation}`);
        }
      })
      .finally(() => {
        hdCropInFlight.delete(bestJob.photoId);
        if (open && session === hdCropSession) pumpHdCropQueue();
      });
  }
}

const view = () => document.getElementById('faces-view');
const scroller = () => document.getElementById('faces-scroll');
const content = () => document.getElementById('faces-content');

function loadOrigins() {
  try {
    const stored = JSON.parse(localStorage.getItem(ORIGINS_STORAGE_KEY));
    if (Array.isArray(stored)) return new Set(stored.filter(id => ORIGINS.some(origin => origin.id === id)));
  } catch { /* valeur absente ou illisible */ }
  return new Set(ORIGINS.map(origin => origin.id));
}

function renderOriginFilters() {
  const container = document.getElementById('faces-origin-filters');
  container.replaceChildren(...ORIGINS.map(origin => {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = `faces-status-chip faces-origin-chip${visibleOrigins.has(origin.id) ? ' active' : ''}`;
    button.setAttribute('aria-pressed', String(visibleOrigins.has(origin.id)));
    button.append(...chipContent(t(origin.label), scopedFaces().filter(face => face.origin === origin.id).length));
    button.addEventListener('click', () => {
      if (visibleOrigins.has(origin.id)) visibleOrigins.delete(origin.id); else visibleOrigins.add(origin.id);
      try { localStorage.setItem(ORIGINS_STORAGE_KEY, JSON.stringify([...visibleOrigins])); } catch { /* stockage indisponible */ }
      rebuild();
    });
    return button;
  }));
}

// « Regrouper les inconnus » : groupes de visages inconnus ressemblants parmi les photos affichées (second clic : annule le regroupement).
// Le bouton vit dans le titre « Visages inconnus » de la grille (createSeparator) ; il est recréé à chaque rebuild, d'où `clusterBusy`.
let clusterBusy = false;
async function toggleClusters() {
  if (clusterBusy) return;
  if (clusters) {
    clusters = null;
    rebuild();
    return;
  }
  clusterBusy = true;
  let groups;
  try {
    groups = await invoke('cluster_unknown_faces', { photoIds: viewPhotoIds() });
  } catch (error) {
    host.showToast(String(error));
    return;
  } finally {
    clusterBusy = false;
  }
  clusters = new Map();
  groups.forEach((ids, index) => { for (const id of ids) clusters.set(id, index + 1); });
  if (!visibleStatuses.has('unknown')) {
    visibleStatuses.add('unknown');
    saveStatuses();
  }
  rebuild();
  host.showToast(tp('{count} group of similar unknown faces', groups.length));
}

function loadStatuses() {
  try {
    const stored = JSON.parse(localStorage.getItem(STATUSES_STORAGE_KEY));
    if (Array.isArray(stored)) return new Set(stored.filter(id => STATUSES.some(status => status.id === id)));
  } catch { /* valeur absente ou illisible */ }
  return new Set(DEFAULT_STATUSES);
}

function saveStatuses() {
  try { localStorage.setItem(STATUSES_STORAGE_KEY, JSON.stringify([...visibleStatuses])); } catch { /* stockage indisponible */ }
}

export function isFacesViewOpen() {
  return open;
}

// Des visages sont sélectionnés : une lettre tapée commence un nom (la touche G n'ouvre alors pas le guide, voir main.js).
export function hasFaceSelection() {
  return open && selected.size > 0;
}

// Ouvre la vue Visages ; `statuses` (facultatif) : statuts à afficher (ex. depuis la section Personnes, « À valider »).
export function openFacesView(statuses = null) {
  host.closePersonsView(); // une seule des deux vues (Personnes, gestion) à la fois
  clearAutoFaceWrites();
  if (statuses) {
    visibleStatuses = new Set(statuses);
    saveStatuses();
  }
  open = true;
  view().hidden = false;
  document.getElementById('faces-empty').hidden = true; // message recalculé une fois les visages chargés (rebuild)
  host.setPhotoGridVisible(false);
  document.getElementById('btn-toggle-faces')?.classList.add('active');
  renderStatusFilters();
  reloadFacesView();
  scroller().focus({ preventScroll: true });
}

export function closeFacesView() {
  if (!open) return;
  open = false;
  // Le regroupement vaut pour les photos affichées à ce moment : il n'est pas conservé d'une ouverture à l'autre.
  clusters = null;
  clearUndo('faces'); // snapshots only make sense for the faces currently loaded
  pendingMode = false;
  // Miniatures relues à la prochaine ouverture : elles ont pu être régénérées (résolution du cache, fichier modifié) et la liste ne grossit pas.
  thumbnailInfo.clear();
  clearHdCropCache();
  document.getElementById('btn-faces-pending')?.classList.remove('active');
  view().hidden = true;
  host.setPhotoGridVisible(true);
  document.getElementById('btn-toggle-faces')?.classList.remove('active');
}

export function toggleFacesView() {
  if (open) requestCloseFacesView(); else openFacesView();
}

// Quitte la vue en demandant quoi faire des visages en attente d'écriture (comme à la fermeture de l'application) : les écrire, les laisser en
// attente, les abandonner (chaque photo retrouve les visages de son fichier) ou rester dans la vue. Renvoie vrai si la vue est fermée.
export async function requestCloseFacesView() {
  if (!open) return true;
  const pending = getPendingFaceWriteCount();
  // Une écriture est déjà en cours : elle s'occupe de ces visages, on ne pose pas de question.
  if (pending > 0 && !isWriteLocked()) {
    const choice = await choiceDialog({
      title: t('Pending changes'),
      message: tp('{count} photo has pending writes of faces. Write them now?', pending),
      buttons: [
        { label: t('Write to files'), value: 'write', primary: true, tone: 'blue' },
        { label: t('Write later'), value: 'later', tone: 'orange' },
        { label: t('Discard changes'), value: 'discard', tone: 'red' },
        { label: t('Cancel'), value: 'cancel', cancel: true },
      ],
    });
    if (choice === 'cancel') return false;
    if (choice === 'write') {
      // Écriture non lancée (question des personnes annulée, file indisponible…) : on reste dans la vue, les visages restent en attente.
      if (!(await applyPending({ includeLibrary: true }))) return false;
    } else if (choice === 'discard') {
      try {
        await invoke('discard_pending_face_writes');
      } catch (error) {
        host.showToast(String(error));
        return false;
      }
      clearUndo('faces');
      dropFaceUndoFromCommon();
      await refreshFaces(); // section Personnes, filtre, compteur « N photos »
    }
  }
  closeFacesView();
  return true;
}

// Recharge les visages des photos affichées (changement de dossier ou de filtre, scan terminé, action de révision). Défilement conservé.
export async function reloadFacesView() {
  if (!open) return;
  const token = ++loadToken;
  const photoIds = viewPhotoIds();
  let loaded;
  try {
    loaded = await invoke('get_faces_for_photos', { photoIds });
  } catch (error) {
    console.error('Lecture des visages impossible', error);
    return;
  }
  if (token !== loadToken) return;
  faces = loaded;
  const known = new Set(faces.map(face => face.id));
  selected = new Set([...selected].filter(id => known.has(id)));
  rebuild();
}

// ==========================================
// FILTRE, GROUPES ET DISPOSITION
// ==========================================
// Nom affiché d'un visage : l'alias de sa personne s'il est défini, sinon le nom (mot-clé). La fenêtre « Nommer » garde le nom.
const shownName = face => face.alias || face.name;

// Visages concernés avant les filtres de statut et d'origine : ceux en attente d'écriture (mode « Visages en attente ») ; sinon, si des personnes
// sont choisies (section ou filtre Personnes, « Gérer ses visages »), seulement les leurs (attribués, ou suggérés pour elles) ; sinon tous ceux des
// photos affichées.
function scopedFaces() {
  if (pendingMode) return faces.filter(face => face.dirty);
  const personIds = new Set(getPersonFilterIds());
  if (personIds.size === 0) return faces;
  return faces.filter(face => personIds.has(face.person_id) || (face.state === 'suggested' && personIds.has(face.suggested_person_id)));
}

function groupOf(face) {
  switch (face.state) {
    case 'suggested': return { order: 0, key: `s${face.suggested_person_id}`, personId: face.suggested_person_id, label: t('To confirm: {name}', { name: shownName(face) ?? '?' }), sortName: shownName(face) ?? '' };
    case 'auto':
    case 'confirmed': return { order: 1, key: `p${face.person_id}`, personId: face.person_id, label: shownName(face) ?? '?', sortName: shownName(face) ?? '' };
    case 'unknown': {
      // Inconnus regroupés (« Regrouper les inconnus ») : un groupe par ressemblance, du plus grand au plus petit, puis les visages isolés.
      const cluster = clusters?.get(face.id);
      // `section` : une fois regroupés, les inconnus ont en plus un titre « Visages inconnus » (portant le bouton de regroupement) au-dessus de leurs sous-groupes.
      if (cluster) return { order: 2, key: `c${cluster}`, section: 'unknown', label: t('Unknown no. {number}', { number: cluster }), sortName: String(cluster).padStart(6, '0') };
      return { order: 2.5, key: 'unknown', section: clusters ? 'unknown' : null, label: t(clusters ? 'Other unknown faces' : 'Unknown faces'), hasClusterButton: !clusters, sortName: '' };
    }
    case 'filtered': return { order: 3, key: 'filtered', label: t('Filtered (below the thresholds)'), sortName: '' };
    case 'not_face': return { order: 5, key: 'not_face', label: t('Not faces'), sortName: '' };
    default: return { order: 4, key: 'ignored', label: t('Ignored'), sortName: '' };
  }
}

// Valeurs CSS en px (toute unité, rem compris) : mesurées sur un élément temporaire de la vue.
function readTileMetrics() {
  const probe = document.createElement('div');
  probe.style.cssText = 'position:absolute;visibility:hidden;pointer-events:none;box-sizing:content-box;'
    + 'width:var(--face-tile-size);height:var(--face-tile-gap);padding-left:var(--face-status-bar-width);padding-top:var(--face-separator-height);margin-left:var(--face-bar-reserve)';
  view().append(probe);
  const size = probe.getBoundingClientRect().width - parseFloat(getComputedStyle(probe).paddingLeft);
  const bar = parseFloat(getComputedStyle(probe).paddingLeft) || 0;
  const separator = parseFloat(getComputedStyle(probe).paddingTop) || 0;
  BAR_RESERVE = Math.round(parseFloat(getComputedStyle(probe).marginLeft) || 0);
  const gap = probe.getBoundingClientRect().height - separator;
  probe.remove();
  if (Math.round(separator) > 0) SEPARATOR_HEIGHT = Math.round(separator);
  TILE = Math.round(size) > 0 ? Math.round(size) : 120;
  BAR = Math.round(bar);
  GAP = Math.round(gap);
}

function rebuild() {
  readTileMetrics();
  // En mode « Visages en attente », tous les visages à écrire sont montrés, quels que soient les filtres de statut et d'origine.
  const entries = scopedFaces()
    .filter(face => pendingMode || (visibleStatuses.has(face.state) && visibleOrigins.has(face.origin)))
    .map(face => ({ face, group: groupOf(face) }));
  groupKeyOf = new Map(entries.map(entry => [entry.face.id, entry.group.key]));
  sectionKeyOf = new Map(entries.map(entry => [entry.face.id, entry.group.section]));
  // Groups: to confirm, people (by name), unknown, filtered, ignored; inside a group, automatic assignments before confirmed ones, then (sort
  // "score" only, never for confirmed faces) the most similar faces first, then the faces follow the order of their photos in the main grid (the sort options), left to
  // right inside a photo. Photos that are not displayed (pending-writes mode) come last.
  const photoOrder = new Map(host.getDisplayedPhotoIds().map((photoId, index) => [photoId, index]));
  const orderOf = face => photoOrder.get(face.photo_id) ?? Number.MAX_SAFE_INTEGER;
  entries.sort((a, b) => a.group.order - b.group.order
    || a.group.sortName.localeCompare(b.group.sortName)
    || a.group.key.localeCompare(b.group.key)
    || (a.face.state === 'auto' ? 0 : 1) - (b.face.state === 'auto' ? 0 : 1)
    || (sortMode === 'score' && a.face.state !== 'confirmed' ? (b.face.score ?? 0) - (a.face.score ?? 0) : 0) // confirmed faces: always grid order
    || orderOf(a.face) - orderOf(b.face)
    || a.face.photo_id - b.face.photo_id
    || a.face.x - b.face.x
    || a.face.id - b.face.id);
  shown = entries.map(entry => entry.face);
  shownIds = new Set(shown.map(face => face.id));
  const fullWidth = Math.max(BAR + TILE, scroller().clientWidth - 2 * SIDE_MARGIN);
  const columnsFor = available => Math.max(1, Math.floor((available - BAR + GAP) / (TILE + GAP)));
  // Plus de 5 vignettes en largeur : la barre d'actions passe à droite, à la verticale, et une marge de sa largeur lui est réservée (le nombre de
  // colonnes se calcule alors sans elle, sans que la barre revienne en bas si ce nombre tombe à 5).
  verticalBar = columnsFor(fullWidth) > MAX_COLUMNS_BOTTOM_BAR;
  document.getElementById('faces-action-bar').classList.toggle('vertical', verticalBar);
  const columns = columnsFor(verticalBar ? fullWidth - BAR_RESERVE : fullWidth);
  // Nombre de visages par groupe et par section (titres), comptés en une passe.
  const groupCounts = new Map();
  const sectionCounts = new Map();
  for (const { group } of entries) {
    groupCounts.set(group.key, (groupCounts.get(group.key) || 0) + 1);
    if (group.section) sectionCounts.set(group.section, (sectionCounts.get(group.section) || 0) + 1);
  }
  layout = [];
  faceRows = new Map();
  let y = 0;
  let column = 0;
  let currentGroup = null;
  let currentSection = null;
  let currentState = null;
  entries.forEach((entry, index) => {
    const newGroup = entry.group.key !== currentGroup;
    const newSection = entry.group.section && entry.group.section !== currentSection;
    // Une ligne ne mêle pas les états : une nouvelle ligne commence au changement de groupe ou d'état (une seule bande colorée par ligne).
    if (newGroup || entry.face.state !== currentState) {
      if (column !== 0) { y += TILE + GAP; column = 0; }
      currentState = entry.face.state;
    }
    if (newSection) {
      // Titre de section (inconnus regroupés) : niveau 0 ; ses sous-groupes sont au niveau 1. Il se sélectionne et reste collant avec eux.
      currentSection = entry.group.section;
      const count = sectionCounts.get(currentSection);
      layout.push({ kind: 'separator', key: `s:${currentSection}`, x: SIDE_MARGIN, y, level: 0, label: t('Unknown faces'), count, section: currentSection, hasClusterButton: true });
      y += SEPARATOR_HEIGHT;
    } else if (!entry.group.section) {
      currentSection = null;
    }
    if (newGroup || newSection) {
      currentGroup = entry.group.key;
      const count = groupCounts.get(currentGroup);
      layout.push({ kind: 'separator', key: `g:${currentGroup}`, x: SIDE_MARGIN, y, level: entry.group.section ? 1 : 0, label: entry.group.label, personId: entry.group.personId, count, group: currentGroup, hasClusterButton: !!entry.group.hasClusterButton });
      y += SEPARATOR_HEIGHT;
    }
    if (column === 0) layout.push({ kind: 'bar', key: `b:${entry.face.id}`, x: SIDE_MARGIN, y, state: entry.face.state });
    layout.push({ kind: 'face', key: `f:${entry.face.id}`, x: SIDE_MARGIN + BAR + column * (TILE + GAP), y, index });
    faceRows.set(entry.face.id, y);
    column += 1;
    if (column === columns) { column = 0; y += TILE + GAP; }
  });
  if (column !== 0) y += TILE + GAP;
  contentHeight = y;
  layoutSeparators = layout.filter(item => item.kind === 'separator');
  content().style.height = `${contentHeight}px`;
  for (const node of renderedNodes.values()) node.remove();
  renderedNodes.clear();
  clearSticky(); // recréé par renderVisible avec le nouveau compteur
  renderVisible();
  // Pastilles de statut et d'origine : leurs compteurs ne changent qu'avec les visages ou les filtres, pas avec la sélection.
  renderStatusFilters();
  renderOriginFilters();
  updateToolbar();
  updateEmptyState();
}

// Vue vide : message centré selon la cause. Aucun visage dans les photos affichées (le plus souvent un dossier sélectionné dans l'arbre) ;
// des visages existent mais les filtres (statuts, origines, personnes) les masquent tous.
function updateEmptyState() {
  const element = document.getElementById('faces-empty');
  if (!element) return;
  element.hidden = shown.length > 0;
  if (element.hidden) return;
  element.textContent = t(faces.length > 0 ? 'A little too selective! Try adjusting your filters'
    : host.hasFolderSelected() ? 'Nobody here, there may be more people in the other folders'
    : 'Nothing to show here');
}

function renderVisible() {
  const area = scroller();
  const top = area.scrollTop - TILE * 2;
  const bottom = area.scrollTop + area.clientHeight + TILE * 2;
  const visible = new Set();
  for (const item of layout) {
    if (item.y + TILE < top || item.y > bottom) continue;
    visible.add(item.key);
    let node = renderedNodes.get(item.key);
    if (!node) {
      node = item.kind === 'separator' ? createSeparator(item)
        : item.kind === 'bar' ? createStatusBar(item)
        : createTile(shown[item.index]);
      // `translate` (et non `transform`) : la propriété `scale` de la sélection (faces.css) s'applique alors après le déplacement, autour du
      // centre de la vignette. Avec `transform`, elle mettrait aussi la position à l'échelle (vignette décalée d'autant plus qu'elle est loin du coin).
      node.style.translate = `${item.x}px ${item.y}px`;
      renderedNodes.set(item.key, node);
      content().append(node);
    }
    if (item.kind === 'face') node.classList.toggle('selected', selected.has(shown[item.index].id));
  }
  for (const [key, node] of renderedNodes) {
    if (!visible.has(key)) { node.remove(); renderedNodes.delete(key); }
  }
  updateStickySeparator(area.scrollTop);
}

// Titres de groupe « collants » : tant qu'un groupe est long, son titre reste en haut de la vue (l'utilisateur sait dans quel groupe il se trouve).
// Les éléments étant positionnés en absolu (grille virtuelle), ce sont des duplicatas des titres courants, calés sur le haut visible ;
// le titre suivant les repousse en arrivant. Deux niveaux : le titre de section (« Visages inconnus » une fois regroupés, niveau 0) reste
// toujours en haut, et le titre de sous-groupe (« Inconnu n° 2 », niveau 1) se cale juste dessous.
const stickySlots = [null, null]; // un emplacement par niveau : { node, key }
function clearSticky() {
  stickySlots.forEach((slot, level) => { slot?.node.remove(); stickySlots[level] = null; });
}
// Les titres collants vivent dans une couche posée par-dessus la zone de défilement, et non dans son contenu : ils ne défilent donc pas avec
// elle (aucun décalage ni saccade, même si la mise à jour suit le défilement avec un léger retard) ; seule la poussée par le titre suivant bouge.
function stickyLayer() {
  const area = scroller();
  let layer = document.getElementById('faces-sticky');
  if (!layer) {
    layer = document.createElement('div');
    layer.id = 'faces-sticky';
    layer.className = 'faces-sticky';
    area.after(layer);
  }
  Object.assign(layer.style, { top: `${area.offsetTop}px`, left: `${area.offsetLeft}px`, width: `${area.clientWidth}px`, height: `${area.clientHeight}px` });
  return layer;
}
function placeSticky(level, item, y, scrollTop) {
  if (stickySlots[level]?.key !== item.key) {
    stickySlots[level]?.node.remove();
    const node = createSeparator(item);
    node.classList.add('faces-separator-sticky', `level-${level}`);
    stickyLayer().append(node);
    stickySlots[level] = { node, key: item.key };
  }
  stickySlots[level].node.style.translate = `${item.x}px ${y - scrollTop}px`;
}
function updateStickySeparator(scrollTop) {
  const separators = layoutSeparators;
  const c0 = separators.findLast(item => item.level === 0 && item.y <= scrollTop);
  const next0 = separators.find(item => item.level === 0 && item.y > scrollTop);
  // Sous-groupe courant : celui dont le vrai titre est passé sous le titre de section collé (donc avant scrollTop + hauteur d'un titre).
  const c1 = c0 && separators.findLast(item => item.level === 1 && item.y <= scrollTop + SEPARATOR_HEIGHT && item.y > c0.y && (!next0 || item.y < next0.y));
  if (c1) {
    // Les deux titres forment un bloc : ils sont repoussés ensemble par le titre de la section suivante, jamais séparés.
    const y0 = Math.min(scrollTop, next0 ? next0.y - 2 * SEPARATOR_HEIGHT : Infinity);
    placeSticky(0, c0, y0, scrollTop);
    placeSticky(1, c1, y0 + SEPARATOR_HEIGHT, scrollTop);
  } else if (c0 && c0.y < scrollTop) {
    // Le vrai titre est sorti de la vue ; sinon (ou sans groupe au-dessus) rien à superposer.
    placeSticky(0, c0, Math.min(scrollTop, next0 ? next0.y - SEPARATOR_HEIGHT : Infinity), scrollTop);
    stickySlots[1]?.node.remove(); stickySlots[1] = null;
  } else {
    clearSticky();
  }
}

// Bande verticale colorée à gauche d'une ligne de vignettes (couleur de l'état commun aux visages de la ligne).
function createStatusBar(item) {
  const node = document.createElement('div');
  node.className = `faces-row-bar state-${item.state}`;
  return node;
}

// Compteur d'un titre de groupe ou d'une pastille : même présentation partout, sans parenthèses.
function countBadge(count) {
  const badge = document.createElement('span');
  badge.className = 'faces-count-badge';
  badge.textContent = String(count);
  return badge;
}

function chipContent(label, count) {
  const text = document.createElement('span');
  text.className = 'faces-chip-label';
  text.textContent = label;
  return [text, countBadge(count)];
}

function createSeparator(item) {
  const node = document.createElement('div');
  node.className = 'group-separator faces-separator';
  // Clic sur le titre d'un groupe : tous ses visages sont sélectionnés (ex. nommer d'un coup un groupe d'inconnus) ; Ctrl + clic : ajoutés.
  node.title = t('Click: select the faces of this group (Ctrl+click: add them)');
  node.addEventListener('click', event => {
    event.stopPropagation();
    const ids = shown.filter(face => (item.section ? sectionKeyOf.get(face.id) === item.section : groupKeyOf.get(face.id) === item.group)).map(face => face.id);
    if (!(event.ctrlKey || event.metaKey)) clearSelection();
    for (const id of ids) selected.add(id);
    selectionOrder.push(...ids.slice().reverse()); // le premier visage du groupe compte comme le dernier sélectionné : la barre se place en haut du groupe
    selectionChanged();
  });
  const label = document.createElement('span');
  label.className = 'group-separator-label';
  label.textContent = item.label;
  node.append(label, countBadge(item.count));
  // Round avatar of the person's representative face, to compare their faces with a face already known for them (grows on hover).
  const cover = item.personId != null ? getPersonCover(item.personId) : null;
  if (cover) {
    const avatar = document.createElement('span');
    avatar.className = 'faces-group-avatar';
    fillAvatar(avatar, cover);
    node.append(avatar);
  }
  if (item.hasClusterButton) {
    // « Regrouper les inconnus » : sur le titre « Visages inconnus » (second clic : annule le regroupement).
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'faces-cluster-button';
    button.classList.toggle('active', !!clusters);
    button.textContent = t('Group unknown faces');
    button.title = t('Group the similar unknown faces of the displayed photos (click again to ungroup)');
    button.addEventListener('click', event => { event.stopPropagation(); toggleClusters(); });
    node.append(button);
  }
  return node;
}

const STATE_TITLES = { suggested: 'To confirm', auto: 'Automatic', confirmed: 'Confirmed', unknown: 'Unknown', filtered: 'Filtered', ignored: 'Ignored', not_face: 'Not a face' };

function createTile(face) {
  const node = document.createElement('div');
  node.className = `face-tile state-${face.state}`;
  node.dataset.faceId = String(face.id);
  node.dataset.photoId = String(face.photo_id);
  const image = document.createElement('div');
  image.className = 'face-tile-image';
  loadCrop(image, face, node);
  const label = document.createElement('span');
  label.className = 'face-tile-label';
  label.textContent = face.state === 'suggested' ? `${shownName(face) ?? '?'} ?` : (shownName(face) ?? '');
  node.append(image, label);
  if (face.score != null && face.state !== 'confirmed') {
    const score = document.createElement('span');
    score.className = 'face-tile-score';
    score.textContent = face.score.toFixed(2).replace(/^(-?)0\./, '$1.'); // ".83" rather than "0.83"
    node.append(score);
  }
  node.title = `${t(STATE_TITLES[face.state] ?? face.state)}${shownName(face) ? ` · ${shownName(face)}` : ''}${face.score != null ? ` · ${t('similarity')} ${face.score.toFixed(2)}` : ''}`;
  node.addEventListener('click', event => onTileClick(face, event));
  node.addEventListener('dblclick', () => host.openPhotoFullscreen(face.photo_id));
  return node;
}

// Vignette : la zone du visage (orientée comme la miniature), élargie et rendue carrée, découpée dans la miniature en cache.
function loadCrop(element, face, tileNode) {
  if (minCropResolution > 0) {
    const cachedUrl = getHdCropCached(hdCropKey(face));
    if (cachedUrl) {
      applyHdCropToElement(element, cachedUrl);
      tileNode.dataset.thumbReady = '1';
      if (hdCropQueue.size > 0) scheduleHdCropPump();
      return;
    }
  }
  let info = thumbnailInfo.get(face.path);
  if (!info) {
    // Dropped when the tile has left the screen before its turn; the entry is then forgotten so that a later tile asks again.
    info = host.getThumbnailUrl(face.path, () => element.isConnected).then(url => new Promise(resolve => {
      if (!url && !element.isConnected) thumbnailInfo.delete(face.path);
      if (!url) { resolve(null); return; }
      const probe = new Image();
      probe.onload = () => resolve({ url, width: probe.naturalWidth, height: probe.naturalHeight });
      probe.onerror = () => resolve(null);
      probe.src = url;
    }));
    thumbnailInfo.set(face.path, info);
  }
  info.then(thumbnail => {
    tileNode.dataset.thumbReady = '1';
    if (!thumbnail || !element.isConnected || !(thumbnail.width > 0 && thumbnail.height > 0)) {
      if (hdCropQueue.size > 0) scheduleHdCropPump();
      return;
    }
    const { url, width, height } = thumbnail;
    const crop = faceCropStyle(face, face.orientation, width, height, 1.3);
    element.style.backgroundImage = `url("${url}")`;
    element.style.backgroundSize = crop.size;
    element.style.backgroundPosition = crop.position;

    if (minCropResolution <= 0) return;
    const key = hdCropKey(face);
    if (!hdCropCache.has(key) && !hdCropNoGain.has(key)) {
      const kind = hdCropFormatKind(face.path);
      if (kind) {
        const thumbSide = cropSideInImage(face, face.orientation, width, height);
        if (thumbSide < minCropResolution && origCropSide(face) > thumbSide * 1.1) {
          if (!hdCropInFlight.has(face.photo_id)) {
            const existing = hdCropQueue.get(face.photo_id);
            if (existing) {
              existing.minThumbSide = Math.min(existing.minThumbSide, thumbSide);
            } else {
              hdCropQueue.set(face.photo_id, {
                photoId: face.photo_id,
                path: face.path,
                orientation: face.orientation,
                photoWidth: face.photo_width,
                photoHeight: face.photo_height,
                thumbWidth: width,
                thumbHeight: height,
                isHeic: kind === 'heic',
                minThumbSide: thumbSide,
                y: faceRows.get(face.id) ?? 0,
              });
            }
          }
        }
      }
    }
    if (hdCropQueue.size > 0) scheduleHdCropPump();
  }).catch(() => {
    tileNode.dataset.thumbReady = '1';
    if (hdCropQueue.size > 0) scheduleHdCropPump();
  });
}

// ==========================================
// SÉLECTION
// ==========================================
// Même comportement que la grille des photos : clic = ce visage seul ; Ctrl + clic = ajouté ou retiré ; Maj + clic = plage depuis le dernier
// visage cliqué AJOUTÉE à la sélection existante (sélection discontinue possible), puis ce visage devient le point de départ.
function onTileClick(face, event) {
  const index = shown.findIndex(item => item.id === face.id);
  const anchorIndex = anchorId === null ? -1 : shown.findIndex(item => item.id === anchorId);
  if (event.shiftKey && anchorIndex >= 0 && index >= 0) {
    const [from, to] = anchorIndex < index ? [anchorIndex, index] : [index, anchorIndex];
    for (let position = from; position <= to; position++) selected.add(shown[position].id);
    selectionOrder.push(face.id);
  } else if (event.ctrlKey || event.metaKey) {
    if (selected.has(face.id)) selected.delete(face.id); else { selected.add(face.id); selectionOrder.push(face.id); }
  } else {
    selected = new Set([face.id]);
    selectionOrder = [face.id];
  }
  anchorId = face.id;
  selectionChanged();
}

// Dernier visage sélectionné dans le temps (encore sélectionné), sinon le premier affiché ; null sans sélection.
function lastSelectedId() {
  for (let index = selectionOrder.length - 1; index >= 0; index--) if (selected.has(selectionOrder[index])) return selectionOrder[index];
  return shown.find(face => selected.has(face.id))?.id ?? null;
}

// Dernières sélections de visages transmises, avec leurs photos : si un changement de sélection est annulé (question des modifications en
// attente, metadata-writes.js), la sélection de visages qui correspondait aux photos rétablies est retrouvée (voir restoreFaceSelection).
const MAX_SELECTION_HISTORY = 10;
const selectionHistory = []; // [{ photoKey, selected, selectionOrder, anchorId }], la plus récente en dernier
const photoKeyOf = photoIds => [...new Set(photoIds)].sort((a, b) => a - b).join(',');

// Après tout changement de sélection (clic, Ctrl + A, titre de groupe, Échap, clic dans le vide) : vignettes, barre d'actions, et sélection des
// photos, que suivent les panneaux de droite (Info, Mots-clés, Description) : leurs modifications visent exactement les photos de ces visages.
function selectionChanged() {
  renderVisible();
  updateToolbar();
  const targets = selectedFaces();
  const mainId = lastSelectedId();
  const photoIds = targets.map(face => face.photo_id);
  selectionHistory.push({ photoKey: photoKeyOf(photoIds), selected: new Set(selected), selectionOrder: [...selectionOrder], anchorId });
  if (selectionHistory.length > MAX_SELECTION_HISTORY) selectionHistory.shift();
  host.selectPhotos(photoIds, targets.find(face => face.id === mainId)?.photo_id ?? null);
}

// La sélection de photos a été rétablie (« Annuler » à la question des modifications en attente) : la sélection de visages revient à la
// dernière qui portait sur ces photos, sans renvoyer la sélection de photos (déjà en place). Sans correspondance (sélection faite hors de cette
// vue), les visages de ces photos sont sélectionnés.
export function restoreFaceSelection(photoIds) {
  if (!open) return;
  const key = photoKeyOf(photoIds);
  const index = selectionHistory.findLastIndex(entry => entry.photoKey === key);
  if (index >= 0) {
    const entry = selectionHistory[index];
    selectionHistory.splice(index + 1); // les sélections annulées sont oubliées
    selected = new Set(entry.selected);
    selectionOrder = [...entry.selectionOrder];
    anchorId = entry.anchorId;
  } else {
    const wanted = new Set(photoIds);
    selected = new Set(shown.filter(face => wanted.has(face.photo_id)).map(face => face.id));
    selectionOrder = [...selected];
    anchorId = null;
  }
  renderVisible();
  updateToolbar();
}

// Left / Right arrow: the selection moves to the previous / next face in display order (a single face stays selected; without selection, the
// first face is selected). The grid scrolls to keep it visible.
function moveFaceSelection(step) {
  if (shown.length === 0) return;
  const currentId = lastSelectedId();
  const currentIndex = currentId === null ? -1 : shown.findIndex(face => face.id === currentId);
  selectOnly(shown[currentIndex < 0 ? 0 : Math.max(0, Math.min(shown.length - 1, currentIndex + step))]);
}

// Up / Down arrow: same column in the previous / next row of tiles (the last tile of a shorter row). Rows never mix groups or states, so a
// row is a run of faces sharing the same vertical position. Without selection, the first face is selected.
function moveFaceRow(step) {
  if (shown.length === 0) return;
  const currentId = lastSelectedId();
  const currentIndex = currentId === null ? -1 : shown.findIndex(face => face.id === currentId);
  if (currentIndex < 0) { selectOnly(shown[0]); return; }
  const rowOf = index => faceRows.get(shown[index].id);
  let start = currentIndex;
  while (start > 0 && rowOf(start - 1) === rowOf(currentIndex)) start -= 1;
  let end = currentIndex;
  while (end < shown.length - 1 && rowOf(end + 1) === rowOf(currentIndex)) end += 1;
  const column = currentIndex - start;
  let target;
  if (step < 0) {
    if (start === 0) return;
    let previousStart = start - 1;
    while (previousStart > 0 && rowOf(previousStart - 1) === rowOf(start - 1)) previousStart -= 1;
    target = Math.min(previousStart + column, start - 1);
  } else {
    if (end === shown.length - 1) return;
    let nextEnd = end + 1;
    while (nextEnd < shown.length - 1 && rowOf(nextEnd + 1) === rowOf(end + 1)) nextEnd += 1;
    target = Math.min(end + 1 + column, nextEnd);
  }
  selectOnly(shown[target]);
}

function selectOnly(face) {
  selected = new Set([face.id]);
  selectionOrder = [face.id];
  anchorId = face.id;
  revealFace(face.id);
  selectionChanged();
}

// Scrolls the grid just enough to show the row of a face, leaving room for the sticky group titles (two levels) above it.
function revealFace(id) {
  const row = faceRows.get(id);
  if (row === undefined) return;
  const area = scroller();
  if (row - 2 * SEPARATOR_HEIGHT < area.scrollTop) area.scrollTop = Math.max(0, row - 2 * SEPARATOR_HEIGHT);
  else if (row + TILE > area.scrollTop + area.clientHeight) area.scrollTop = row + TILE - area.clientHeight;
}

function clearSelection() {
  selected.clear();
  selectionOrder = [];
  anchorId = null;
}

// Barre d'actions verticale (à droite) : son haut est aligné avec la dernière vignette sélectionnée dans le temps ; elle suit donc la sélection et
// le défilement, en restant entièrement visible. Barre du bas : aucun placement à calculer.
function positionActionBar() {
  const bar = document.getElementById('faces-action-bar');
  if (!verticalBar || bar.hidden) { bar.style.removeProperty('top'); return; }
  const area = scroller();
  const id = lastSelectedId();
  const row = id === null ? undefined : faceRows.get(id);
  if (row === undefined) return;
  // Écart entre la barre de défilement et le bord droit de la vue : la barre se place à gauche de la barre de défilement.
  bar.style.setProperty('--face-bar-scrollbar', `${area.offsetWidth - area.clientWidth}px`);
  const wanted = area.offsetTop + row - area.scrollTop;
  const lowest = area.offsetTop + area.clientHeight - bar.offsetHeight - 8;
  bar.style.top = `${Math.max(area.offsetTop + 8, Math.min(wanted, lowest))}px`;
}

function selectedFaces() {
  return shown.filter(face => selected.has(face.id));
}

// ==========================================
// BARRE D'OUTILS : FILTRE PAR STATUT, ACTIONS
// ==========================================
function renderStatusFilters() {
  const container = document.getElementById('faces-status-filters');
  container.replaceChildren(...STATUSES.map(status => {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = `faces-status-chip state-${status.id}${visibleStatuses.has(status.id) ? ' active' : ''}`;
    button.setAttribute('aria-pressed', String(visibleStatuses.has(status.id)));
    const count = scopedFaces().filter(face => face.state === status.id).length;
    button.append(...chipContent(t(status.chip ?? status.label), count));
    // Pastille raccourcie : le nom complet reste disponible en infobulle et pour les lecteurs d'écran.
    if (status.chip) {
      button.title = t(status.label);
      button.setAttribute('aria-label', `${t(status.label)} : ${count}`);
    }
    button.addEventListener('click', event => {
      // Shift + clic : ce statut seul est affiché, tous les autres sont masqués.
      if (event.shiftKey) visibleStatuses = new Set([status.id]);
      else if (visibleStatuses.has(status.id)) visibleStatuses.delete(status.id);
      else visibleStatuses.add(status.id);
      saveStatuses();
      rebuild();
    });
    return button;
  }));
}

function updateToolbar() {
  const targets = selectedFaces();
  document.getElementById('faces-count').textContent = tp('{count} face shown', shown.length);
  // Barre d'actions flottante : visible seulement quand des visages sont sélectionnés.
  const actionBar = document.getElementById('faces-action-bar');
  actionBar.hidden = targets.length === 0;
  document.getElementById('faces-selection-label').textContent = tp('{count} face selected', targets.length);
  const hasConfirmable = targets.some(face => face.state === 'suggested' || face.state === 'auto');
  document.getElementById('btn-faces-confirm').disabled = !hasConfirmable;
  document.getElementById('btn-faces-name').disabled = targets.length === 0;
  // A filtered face (below the detection thresholds) can also be promoted to "unknown".
  document.getElementById('btn-faces-unknown').disabled = !targets.some(face => face.person_id != null || face.suggested_person_id != null || face.state === 'filtered');
  const ignored = targets.filter(face => face.state === 'ignored');
  document.getElementById('btn-faces-ignore').disabled = targets.length === ignored.length;
  document.getElementById('btn-faces-unignore').hidden = ignored.length === 0;
  const notFaces = targets.filter(face => face.state === 'not_face');
  document.getElementById('btn-faces-not-face').disabled = targets.length === notFaces.length;
  document.getElementById('btn-faces-is-face').hidden = notFaces.length === 0;
  // Visage représentatif : un seul visage, attribué à une personne (automatiquement ou confirmé).
  document.getElementById('btn-faces-cover').disabled = !(targets.length === 1 && targets[0].person_id != null);
  positionActionBar();
  updateWriteButton();
}

// « Visage représentatif » : ce visage devient l'image de sa personne (section et vue Personnes ; vignette régénérée depuis la photo d'origine).
async function useAsCover() {
  const [face] = selectedFaces();
  if (!face || face.person_id == null) return;
  try {
    await invoke('set_person_cover', { personId: face.person_id, faceId: face.id });
  } catch (error) {
    host.showToast(String(error));
    return;
  }
  await refreshFaces();
  host.showToast(t('Cover face of {name} changed', { name: shownName(face) ?? '?' }));
}

// « Écrire dans les fichiers » (toujours présent, grisé pendant une écriture ou sans rien à écrire) suivi, s'il y a des visages en attente de
// toute la photothèque, du bouton « N photos » (vert, comme Confirmé) qui bascule l'affichage de ces visages.
function updateWriteButton() {
  const button = document.getElementById('btn-faces-write');
  const pending = getPendingFaceWriteCount();
  button.disabled = pending === 0 || isWriteLocked();
  const pendingButton = document.getElementById('btn-faces-pending');
  if (pending === 0 && pendingMode) setPendingMode(false);
  pendingButton.textContent = tp('{count} photo', pending);
  pendingButton.hidden = pending === 0;
}

// Bouton « N photos » : bascule entre les visages à écrire de toute la photothèque et ceux des photos affichées.
function setPendingMode(enabled) {
  pendingMode = enabled;
  const button = document.getElementById('btn-faces-pending');
  button.classList.toggle('active', enabled);
  button.setAttribute('aria-pressed', String(enabled));
  if (selected.size > 0) {
    clearSelection();
    selectionChanged(); // les panneaux de droite ne visent plus les photos des visages qui étaient sélectionnés
  } else {
    clearSelection();
  }
  reloadFacesView();
}

function writeFaces() {
  if (getPendingFaceWriteCount() === 0 || isWriteLocked()) return;
  applyPending({ includeLibrary: true });
}

// Photos de la vue : celles dont les visages sont à écrire (mode « Visages en attente »), sinon celles de la grille des photos.
const viewPhotoIds = () => (pendingMode ? getPendingFaceWritePhotoIds() : host.getDisplayedPhotoIds());

// Réattribution des autres visages des photos de la vue (après une action), puis rechargement de la section Personnes et de cette vue.
// `photoIds` : relevés avant l'action (en mode attente, la liste change après elle).
async function recognizeAndRefresh(photoIds) {
  try {
    await invoke('recognize_faces', { photoIds });
  } catch (error) {
    console.error('Réattribution impossible', error);
  }
  await refreshFaces(); // section Personnes, filtre, et cette vue (voir faces-panel.js)
}

// Une action de révision (ou une fenêtre « Nommer ») à la fois : sinon actions et réattributions s'entrelacent sur une sélection qui change.
let actionBusy = false;

// Toast after a review action: [message naming the person (one person only), message without a name]; both are plural keys on the number of photos.
const ACTION_MESSAGES = {
  confirm_faces: ['Face of {name} confirmed on {count} photo', 'Faces confirmed on {count} photo'],
  assign_faces: ['Face of {name} assigned on {count} photo', 'Faces assigned on {count} photo'],
  set_faces_unknown: [null, 'Faces set as unknown on {count} photo'],
  ignore_faces: [null, 'Faces ignored on {count} photo'],
  mark_faces_not_a_face: [null, 'Faces marked as not faces on {count} photo'],
  unignore_faces: [null, 'Faces no longer ignored on {count} photo'],
  unmark_faces_not_a_face: [null, 'Faces marked as faces on {count} photo'],
};

// Filters `targets` to faces that the command actually modifies so snapshot and undo breakdown counts stay accurate on mixed selections.
function eligibleTargets(command, targets) {
  switch (command) {
    case 'confirm_faces':
      return targets.filter(face => (face.state === 'suggested' || face.state === 'auto') && (face.person_id != null || face.suggested_person_id != null));
    case 'set_faces_unknown':
      return targets.filter(face => face.person_id != null || face.suggested_person_id != null || face.state !== 'unknown');
    case 'ignore_faces':
      return targets.filter(face => face.state !== 'ignored');
    case 'unignore_faces':
      return targets.filter(face => face.state === 'ignored');
    case 'mark_faces_not_a_face':
      return targets.filter(face => face.state !== 'not_face');
    case 'unmark_faces_not_a_face':
      return targets.filter(face => face.state === 'not_face');
    default:
      return targets;
  }
}

// State of the faces before an action (null if it cannot be read: the action then simply cannot be undone).
async function snapshotFaces(targets) {
  try {
    return await invoke('snapshot_faces', { faceIds: targets.map(face => face.id) });
  } catch (error) {
    console.error('Snapshot of the faces impossible', error);
    return null;
  }
}

// The only person named by the faces, or null when there are none or several.
function singleName(targets) {
  const names = new Set(targets.map(shownName).filter(Boolean));
  return names.size === 1 ? [...names][0] : null;
}

// Toast "Face of Alex confirmed on 32 photos" with Undo + History actions, and pushes the entry onto the Faces undo stack.
function announceAction(command, targets, snapshots, name, breakdown) {
  const photoCount = new Set(targets.map(face => face.photo_id)).size;
  const [named, plain] = ACTION_MESSAGES[command];
  const message = tp(name && named ? named : plain, photoCount, { name });
  let undoEntry = null;
  if (snapshots) {
    const meta = {
      kind: 'face',
      command,
      count: targets.length,
      targetName: command === 'assign_faces' ? name : null,
      breakdown,
    };
    undoEntry = pushUndo('faces', {
      meta,
      canRun: () => !actionBusy && open,
      run: async () => {
        actionBusy = true;
        try {
          const photoIds = viewPhotoIds();
          await invoke('restore_faces', { snapshots });
          await recognizeAndRefresh(photoIds);
          host.showToast(formatUndoToast(meta), hasUndo('faces') ? historyToastAction() : null);
        } catch (error) {
          host.showToast(String(error));
        } finally {
          actionBusy = false;
        }
      },
    });
  }
  host.showToast(message, undoEntry ? undoToastActions('faces', undoEntry) : null);
}

// Action de révision sur les visages sélectionnés, puis réattribution des autres visages et rechargement.
async function runAction(command, extraArgs = {}) {
  const targets = eligibleTargets(command, selectedFaces());
  if (targets.length === 0 || actionBusy) return null;
  actionBusy = true;
  try {
    const photoIds = viewPhotoIds();
    const snapshots = await snapshotFaces(targets);
    const name = singleName(targets); // before the action: the names the faces carried
    const breakdown = buildFaceBreakdown(targets);
    let result;
    try {
      result = await invoke(command, { faceIds: targets.map(face => face.id), ...extraArgs });
    } catch (error) {
      host.showToast(faceNameErrorMessage(error));
      return null;
    }
    await recognizeAndRefresh(photoIds);
    announceAction(command, targets, snapshots, name, breakdown);
    return result;
  } finally {
    actionBusy = false;
  }
}

// Nommer les visages sélectionnés (fenêtre partagée avec le plein écran : faces-panel.js, promptPersonName). `typed` : premier caractère tapé
// sur la vignette (saisie directe). Les frappes suivantes, avant l'apparition de la fenêtre, n'en ouvrent pas une autre.
async function nameSelection(typed = null) {
  const targets = selectedFaces();
  if (targets.length === 0 || actionBusy) return;
  actionBusy = true;
  try {
    const photoIds = viewPhotoIds();
    await promptPersonName({
      title: t('Name the faces'),
      message: tp('Person shown on the {count} selected face (existing person, keyword path, or new name)', targets.length),
      proposed: typed ?? targets.find(face => face.name)?.name ?? '',
      selectValue: typed === null,
      submit: async args => {
        const snapshots = await snapshotFaces(targets);
        const breakdown = buildFaceBreakdown(targets);
        await invoke('assign_faces', { faceIds: targets.map(face => face.id), ...args });
        await recognizeAndRefresh(photoIds);
        // The person is read back from the reloaded faces (the dialog may have designated her by id or keyword rather than by name).
        const assigned = faces.find(face => face.id === targets[0].id);
        announceAction('assign_faces', targets, snapshots, (assigned && shownName(assigned)) || args.name || null, breakdown);
      },
    });
  } finally {
    actionBusy = false;
  }
}

// ==========================================
// INITIALISATION
// ==========================================
// hostApi : getDisplayedPhotoIds(), hasFolderSelected(), getThumbnailUrl(path), selectPhotos(photoIds, mainPhotoId), openPhotoFullscreen(photoId), setPhotoGridVisible(visible), showToast(message),
// getPersonRoot(), isFullscreen().
export function initFacesGrid(hostApi) {
  host = hostApi;
  let scrollPending = false;
  scroller().addEventListener('scroll', () => {
    updateStickySeparator(scroller().scrollTop); // tout de suite (pas dans le requestAnimationFrame) : les titres collants suivent le défilement
    if (hdCropQueue.size > 0) scheduleHdCropPump();
    if (scrollPending) return;
    scrollPending = true;
    requestAnimationFrame(() => { scrollPending = false; renderVisible(); positionActionBar(); });
  });
  window.addEventListener('resize', () => { if (open) rebuild(); });
  // La largeur de la vue change aussi sans que la fenêtre bouge (aperçu ou panneaux affichés ou masqués) : les vignettes sont alors replacées.
  // On observe la vue entière (sa largeur ne dépend pas de la barre de défilement) et on ne réagit qu'à un vrai changement de largeur.
  const facesView = document.getElementById('faces-view');
  let observedWidth = facesView.clientWidth;
  new ResizeObserver(() => {
    const width = facesView.clientWidth;
    if (width === observedWidth) return;
    observedWidth = width;
    if (open && width > 0) rebuild();
  }).observe(facesView);
  // Clic dans une zone vide de la grille (ni vignette, ni modificateur) : tous les visages sont désélectionnés.
  scroller().addEventListener('click', event => {
    if (event.target instanceof Element && event.target.closest('.face-tile')) return;
    if (event.ctrlKey || event.metaKey || event.shiftKey || selected.size === 0) return;
    clearSelection();
    selectionChanged();
  });
  // Le bouton « Visages » de la barre du haut ouvre la vue Personnes (main.js) ; cette vue a son bouton de retour vers elle.
  document.getElementById('btn-faces-persons').addEventListener('click', () => host.openPersonsView());
  // Après un clic dans la barre d'actions, le focus revient à la grille : sinon Entrée (valider) activerait aussi le bouton resté actif.
  document.getElementById('faces-action-bar').addEventListener('click', () => scroller().focus({ preventScroll: true }));
  document.getElementById('btn-faces-cover').addEventListener('click', useAsCover);
  document.getElementById('btn-faces-confirm').addEventListener('click', () => runAction('confirm_faces'));
  document.getElementById('btn-faces-name').addEventListener('click', () => nameSelection());
  document.getElementById('btn-faces-unknown').addEventListener('click', () => runAction('set_faces_unknown'));
  document.getElementById('btn-faces-ignore').addEventListener('click', () => runAction('ignore_faces'));
  document.getElementById('btn-faces-unignore').addEventListener('click', () => runAction('unignore_faces'));
  document.getElementById('btn-faces-not-face').addEventListener('click', () => runAction('mark_faces_not_a_face'));
  document.getElementById('btn-faces-is-face').addEventListener('click', () => runAction('unmark_faces_not_a_face'));
  // Clavier de la vue : Entrée valide, Ctrl + A sélectionne tout, Échap désélectionne. Les raccourcis des photos sont coupés pendant ce temps
  // (voir le gestionnaire de main.js).
  document.getElementById('btn-faces-write').addEventListener('click', writeFaces);
  document.getElementById('btn-faces-pending').addEventListener('click', () => setPendingMode(!pendingMode));
  onLockChange(() => { if (open) updateWriteButton(); });
  // Ctrl + Entrée : écriture des visages en attente. Écouté en phase de capture, avant le Ctrl + Entrée du panneau Mots-clés.
  window.addEventListener('keydown', event => {
    if (!open || host.isFullscreen() || document.querySelector('.modal:not(.hidden)')) return;
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.key !== 'Enter') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!event.repeat) writeFaces();
  }, true);
  window.addEventListener('keydown', event => {
    if (!open || host.isFullscreen() || document.querySelector('.modal:not(.hidden)')) return;
    if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement || event.target instanceof HTMLSelectElement) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      if (!event.repeat && !document.getElementById('btn-faces-confirm').disabled) runAction('confirm_faces');
    } else if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
      // Previous / next face (the arrows also move the scroll of the focused grid otherwise).
      event.preventDefault();
      moveFaceSelection(event.key === 'ArrowRight' ? 1 : -1);
    } else if ((event.key === 'ArrowUp' || event.key === 'ArrowDown') && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
      // Previous / next row of tiles.
      event.preventDefault();
      moveFaceRow(event.key === 'ArrowDown' ? 1 : -1);
    } else if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'z') {
      // Ctrl+Z: undo the last review action.
      event.preventDefault();
      if (!event.repeat) runUndo('faces');
    } else if (['-', '/', 'Delete'].includes(event.key) && !event.ctrlKey && !event.metaKey && !event.altKey) {
      // - : Inconnu ; / : Ignorer ; Suppr : Pas un visage. Même effet que les boutons de la barre d'actions (et seulement s'ils sont actifs) ; ces
      // touches ne sont pas prises pour le début d'un nom. Inactives pendant la fenêtre « Nommer » (fenêtre modale : voir le garde plus haut).
      event.preventDefault();
      const button = document.getElementById({ '-': 'btn-faces-unknown', '/': 'btn-faces-ignore', Delete: 'btn-faces-not-face' }[event.key]);
      if (!event.repeat && selected.size > 0 && !button.disabled) button.click();
    } else if (event.key.length === 1 && event.key !== ' ' && !event.ctrlKey && !event.metaKey && !event.altKey && selected.size > 0) {
      // Saisie directe : une lettre tapée sur les visages sélectionnés ouvre « Nommer » avec cette lettre.
      event.preventDefault();
      nameSelection(event.key);
    } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') {
      event.preventDefault();
      selected = new Set(shown.map(face => face.id));
      selectionOrder = shown.map(face => face.id).reverse();
      selectionChanged();
    } else if (event.key === 'Escape' && selected.size > 0) {
      event.preventDefault();
      clearSelection();
      selectionChanged();
    }
  });
  renderSortButton();
  document.getElementById('btn-faces-sort').addEventListener('click', () => {
    sortMode = sortMode === 'score' ? 'grid' : 'score';
    try { localStorage.setItem(SORT_STORAGE_KEY, sortMode); } catch { /* storage unavailable: choice not remembered */ }
    renderSortButton();
    rebuild();
  });
  const minResSelect = document.getElementById('face-review-min-resolution');
  if (minResSelect) {
    minResSelect.value = String(minCropResolution);
    minResSelect.addEventListener('change', () => {
      const value = Number(minResSelect.value);
      minCropResolution = ALLOWED_MIN_RESOLUTIONS.includes(value) ? value : DEFAULTS.faceReviewMinResolution;
      minResSelect.value = String(minCropResolution);
      writeStored(MIN_RES_STORAGE_KEY, minCropResolution);
      if (minCropResolution === 0) {
        clearHdCropCache();
      } else {
        hdCropQueue.clear();
        hdCropNoGain.clear();
      }
      if (open) rebuild();
    });
  }
  onLanguageChange(() => { renderSortButton(); if (open) rebuild(); });
}
