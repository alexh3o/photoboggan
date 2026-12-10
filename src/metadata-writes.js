// Écriture des métadonnées éditées dans le panneau de droite (onglets Mots-clés et Description) : un seul circuit pour les deux onglets.
//
// Chaque onglet est un « éditeur » qui garde ses modifications en attente (voir registerEditor). « Appliquer », Ctrl+Entrée, le changement de
// sélection (après confirmation, ou automatiquement selon le réglage) et la fermeture de l'application écrivent en une seule fois tout ce qui
// attend dans les deux onglets : un fichier n'est réécrit qu'une fois, avec ses mots-clés, son titre et sa description (commande
// apply_metadata_changes, voir keywords.rs). Une seule écriture à la fois : « Appliquer » est grisé tant qu'elle dure.

import { invoke } from '@tauri-apps/api/core';
import { t, tp } from './i18n.js';
import { readBool } from './settings-defaults.js';

const AUTO_APPLY_STORAGE_KEY = 'keywordsAutoApply'; // réglage « Appliquer automatiquement les modifications » (Paramètres, onglet Métadonnées)
const QUEUE_THRESHOLD = 20; // à partir de ce nombre de fichiers, l'écriture passe par la file de tâches

let host = null; // services de main.js, voir initMetadataWrites
const editors = [];
let directWrites = 0; // écritures directes (moins de QUEUE_THRESHOLD fichiers) en cours
let queuedWrites = 0; // écritures passées par la file de tâches, pas encore terminées (ni retirées de la file)
let preparingWrites = 0; // pre-write conflict resolution (e.g. face/keyword modal) before runWrite starts
let inFlightSentBy = null; // Map<editor, Map<photo_id, item>> for the active runWrite batch, null when idle
const lockListeners = new Set();
let lastWriteOk = false; // la dernière écriture directe s'est terminée sans échec ni arrêt (utile à la fermeture de l'application)
let pendingPrompt = null; // question en cours au changement de sélection (partagée par les deux onglets)
let promptOpen = false;
let closing = false; // fermeture de l'application en cours (question, puis écriture finale) : pas de seconde fermeture en parallèle

export const isAutoApply = () => readBool(AUTO_APPLY_STORAGE_KEY);

// La proposition « Toujours écrire automatiquement » n'est faite qu'une fois : à la première question posée au changement de sélection.
const AUTO_APPLY_ASKED_STORAGE_KEY = 'keywordsAutoApplyAsked';
const wasAutoApplyOffered = () => localStorage.getItem(AUTO_APPLY_ASKED_STORAGE_KEY) === 'true';

// Active ou désactive l'écriture automatique (même réglage que la case des Paramètres, qui est mise à jour).
function setAutoApply(enabled) {
  localStorage.setItem(AUTO_APPLY_STORAGE_KEY, String(enabled));
  const autoApplyBox = document.getElementById('keywords-auto-apply');
  if (autoApplyBox) autoApplyBox.checked = enabled;
}
const fileName = path => String(path).split(/[\\/]/).pop();

// Services fournis par main.js : showToast, enqueueKeywordTask, updatePhotoMetadata, findIndicesByPhotoIds, setSelectionIndices,
// showFailedFiles, faceReadingEnabled, refreshFaces.
export function initMetadataWrites(hostApi) {
  host = hostApi;
  const autoApplyBox = document.getElementById('keywords-auto-apply');
  if (autoApplyBox) {
    autoApplyBox.checked = isAutoApply();
    autoApplyBox.addEventListener('change', () => {
      localStorage.setItem(AUTO_APPLY_STORAGE_KEY, String(autoApplyBox.checked));
      localStorage.setItem(AUTO_APPLY_ASKED_STORAGE_KEY, 'true'); // le réglage a été choisi à la main : plus de proposition
    });
  }
}

// Inscrit un onglet éditeur : { isDirty(), targetIds(), pendingItems() -> [{ photo_id, path, keyword_ids? , title?, description?, faces? }],
// afterWrite(result, items), discard(photoIds?), pendingKinds?(), photosMoved?(destinations), photosRemoved?(paths), scope? }. `items` : les éléments que cet éditeur a fournis, tels quels (sans
// les retouches faites avant l'écriture). `discard(photoIds)` : abandon limité à ces photos (sans argument : tout). `pendingKinds()` : types en
// attente, sans construire les éléments. `scope: 'library'` (visages, faces-panel.js) : modifications en attente dans toute la photothèque,
// pas sur la sélection : pas de question au changement de sélection, et écrites seulement par une demande explicite (vue Visages) ou à la fermeture.
export function registerEditor(editor) {
  editors.push(editor);
}

const followsSelection = editor => editor.scope !== 'library';

// Les onglets (boutons, pastilles « modifications en attente ») se mettent à jour quand les modifications en attente de l'un d'eux changent.
// Les écouteurs peuvent rappeler notifyPendingChange : le garde évite la boucle.
const pendingListeners = new Set();
let notifyingPending = false;
export function onPendingChange(listener) {
  pendingListeners.add(listener);
}
export function notifyPendingChange() {
  if (notifyingPending) return;
  notifyingPending = true;
  try {
    for (const listener of pendingListeners) listener();
  } finally {
    notifyingPending = false;
  }
}

const ITEM_FIELDS = ['keyword_ids', 'title', 'description', 'author', 'copyright', 'credit', 'usage_terms', 'author_email', 'faces', 'gps'];
const RIGHTS_FIELDS_SET = new Set(['author', 'copyright', 'credit', 'usage_terms', 'author_email']);

function sameItemField(a, b, field) {
  if (a === b) return true;
  if (a === undefined || b === undefined) return false;
  if (field === 'keyword_ids') return sameIds(a, b);
  if (field === 'gps') return a[0] === b[0] && a[1] === b[1];
  return false;
}

function samePendingItem(a, b) {
  return Boolean(a && b && a.photo_id === b.photo_id && ITEM_FIELDS.every(field => sameItemField(a[field], b[field], field)));
}

function unsentItems(editor) {
  if (!editor.isDirty()) return [];
  const items = editor.pendingItems();
  const sent = inFlightSentBy?.get(editor);
  return sent ? items.filter(item => !samePendingItem(item, sent.get(item.photo_id))) : items;
}

/** Returns true when `editor` has pending edits not yet covered by an in-flight write. */
export function hasEditorUnsentEdits(editor) {
  if (!editor.isDirty()) return false;
  const sent = inFlightSentBy?.get(editor);
  if (!sent) return true;
  return editor.pendingItems().some(item => !samePendingItem(item, sent.get(item.photo_id)));
}

// Types de métadonnées en attente d'écriture, parmi 'keyword_ids', 'title', 'description', 'faces' et 'gps' (une pastille par onglet concerné).
export function pendingKinds() {
  const kinds = new Set();
  for (const editor of editors) {
    if (!hasEditorUnsentEdits(editor)) continue;
    if (editor.pendingKinds && !inFlightSentBy?.has(editor)) {
      for (const kind of editor.pendingKinds()) kinds.add(kind);
      continue;
    }
    for (const item of unsentItems(editor)) {
      for (const field of ['keyword_ids', 'title', 'description', 'faces', 'gps']) if (item[field] !== undefined) kinds.add(field);
      for (const field of RIGHTS_FIELDS_SET) if (item[field] !== undefined) kinds.add('description');
    }
  }
  return kinds;
}

export const isPromptOpen = () => promptOpen;
export const isPendingSelectionActive = () => Boolean(pendingPrompt);
export const waitForPendingSelection = () => (pendingPrompt ? pendingPrompt.then(() => {}, () => {}) : Promise.resolve());
// Modifications en attente, visages de toute la photothèque compris (fermeture de l'application).
export const hasPendingEdits = () => editors.some(hasEditorUnsentEdits);
// Modifications en attente que « Appliquer » des onglets écrit : celles qui suivent la sélection (les visages s'écrivent depuis la vue Visages).
export const hasSelectionEdits = () => editors.some(editor => followsSelection(editor) && hasEditorUnsentEdits(editor));

// ---------------------------------------------------------------------------
// Verrou d'écriture
// ---------------------------------------------------------------------------

// Tant qu'une écriture est en cours (directe, ou tâche en attente / en cours dans la file), « Appliquer » et Ctrl+Entrée sont inactifs.
// Le verrou est libéré dès la fin de l'écriture, avant son compte rendu (fenêtre d'échec, « Retenter »).
export function isWriteLocked() {
  return directWrites > 0 || queuedWrites > 0 || preparingWrites > 0;
}

// `listener()` est appelé à chaque changement possible du verrou (les onglets mettent leurs boutons à jour).
export function onLockChange(listener) {
  lockListeners.add(listener);
}

/** Resolves once no metadata write or pre-write conflict prompt is active. */
export function waitForWriteUnlock() {
  if (!isWriteLocked()) return Promise.resolve();
  return new Promise(resolve => {
    const listener = () => {
      if (!isWriteLocked()) {
        lockListeners.delete(listener);
        resolve();
      }
    };
    lockListeners.add(listener);
  });
}

function notifyLock() {
  for (const listener of lockListeners) listener();
}

// ---------------------------------------------------------------------------
// Fenêtre à choix multiples
// ---------------------------------------------------------------------------

// Tab dans une fenêtre modale : le focus reste dans `modal` (sinon Tab puis Entrée activerait un bouton de l'interface pendant que la question
// attend). Seule la fenêtre du dessus réagit, quand plusieurs sont empilées. Renvoie true si la touche a été traitée.
export function keepFocusInModal(modal, event) {
  if (event.key !== 'Tab') return false;
  // Fenêtres affichées seulement (celles d'index.html restent dans la page, masquées par la classe « hidden »).
  const modals = document.querySelectorAll('.modal:not(.hidden)');
  if (modals[modals.length - 1] !== modal) return false;
  // Éléments réellement affichés (pas ceux d'un onglet masqué des Paramètres).
  const focusable = [...modal.querySelectorAll('button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled)')]
    .filter(element => element.getClientRects().length > 0);
  const inside = modal.contains(document.activeElement);
  const edge = event.shiftKey ? focusable[0] : focusable.at(-1);
  if (!focusable.length || !inside || document.activeElement === edge) {
    event.preventDefault();
    (event.shiftKey ? focusable.at(-1) : focusable[0])?.focus();
  }
  return true;
}

// Fenêtre modale : `buttons` = [{ label, value, primary?, cancel?, tone? }]. Échap choisit le bouton marqué `cancel` (sans lui, Échap ne fait rien).
// `tone` : couleur du bouton, « blue » (écrire), « orange » (plus tard) ou « red » (abandonner) ; sans `tone`, couleur du thème (voir keywords.css).
export function choiceDialog({ title, message, buttons, scrollable = false }) {
  return new Promise(resolve => {
    const modal = document.createElement('div');
    modal.className = 'modal';
    const card = document.createElement('div');
    card.className = 'modal-card keyword-dialog';
    card.setAttribute('role', 'dialog');
    card.setAttribute('aria-modal', 'true');
    const heading = document.createElement('h3');
    heading.textContent = title;
    const body = document.createElement('p');
    body.textContent = message;
    body.style.whiteSpace = 'pre-line';
    if (scrollable) body.classList.add('dialog-scroll-list'); // long lists (every failed file): the text scrolls, the buttons stay visible
    const actions = document.createElement('div');
    actions.className = 'keyword-dialog-actions';
    const close = value => {
      document.removeEventListener('keydown', onKeyDown, true);
      modal.remove();
      resolve(value);
    };
    const onKeyDown = event => {
      if (keepFocusInModal(modal, event) || event.key !== 'Escape') return;
      const cancelButton = buttons.find(button => button.cancel);
      event.preventDefault();
      event.stopPropagation();
      if (cancelButton) close(cancelButton.value);
    };
    let primaryElement = null;
    for (const button of buttons) {
      const element = document.createElement('button');
      element.type = 'button';
      element.textContent = button.label;
      if (button.primary) { element.classList.add('active'); primaryElement = element; }
      if (button.tone) element.classList.add(`tone-${button.tone}`);
      element.addEventListener('click', () => close(button.value));
      actions.append(element);
    }
    card.append(heading, body, actions);
    modal.append(card);
    document.addEventListener('keydown', onKeyDown, true);
    (document.getElementById('app') || document.body).append(modal);
    (primaryElement || actions.firstElementChild)?.focus();
  });
}

// ---------------------------------------------------------------------------
// Écriture dans les fichiers
// ---------------------------------------------------------------------------

// Lance une opération qui réécrit des fichiers (application des modifications, suppression ou renommage d'un mot-clé), verrou d'écriture pris
// pendant sa durée. `count` photos ≥ QUEUE_THRESHOLD : tâche de la file, avec progression et arrêt possible (sauf `forceDirect`) ; sinon commande
// directe. `finish(entry, resultat, erreur)` traite la fin ; `resultat` vaut null si la commande a échoué ou si la tâche a été retirée de la file.
// Renvoie false si l'opération n'a pas pu être lancée (file indisponible), 'queued' si elle est en file, ou le résultat de `finish`.
export async function runLocked(command, args, count, finish, { forceDirect = false } = {}) {
  if (!forceDirect && count >= QUEUE_THRESHOLD) {
    let settled = false;
    // Fin de la tâche (terminée, en échec, ou retirée de la file avant de démarrer : main.js appelle alors onResult avec un résultat null).
    const settle = async (result, error) => {
      if (settled) return;
      settled = true;
      queuedWrites -= 1;
      notifyLock();
      await reportWriteRecoveries();
      await finish(result, error);
    };
    queuedWrites += 1;
    const task = host.enqueueKeywordTask(command, args, count, (result, stopped, error) => settle(result, error));
    if (!task) {
      queuedWrites -= 1;
      host.showToast(t('Metadata writing could not be queued'));
      return false;
    }
    notifyLock();
    return 'queued';
  }
  directWrites += 1;
  notifyLock();
  host.showToast(t('Writing metadata…'));
  let result = null;
  let failure = null;
  try {
    result = await invoke(command, args);
  } catch (error) {
    failure = error;
  } finally {
    directWrites -= 1;
    notifyLock();
  }
  await reportWriteRecoveries();
  return await finish(result, failure);
}

// Files ExifTool left in an unusual state after a failed write (original erased then restored, only copy left as `<file>_exiftool_tmp`,
// temporary copy kept): the backend writes them all to one log file (logs folder of the storage location) and they are shown here in one
// blocking dialog, before the usual end of the operation. Dialogs never overlap: a second report waits for the first to be closed.
const MAX_LISTED_RECOVERIES = 8;
let recoveryChain = Promise.resolve();
function reportWriteRecoveries() {
  recoveryChain = recoveryChain.then(showWriteRecoveries, showWriteRecoveries);
  return recoveryChain;
}

async function showWriteRecoveries() {
  let report = null;
  try {
    report = await invoke('take_write_recoveries');
  } catch (error) {
    console.error('Write recoveries not read:', error);
    return;
  }
  if (!report?.entries?.length) return;
  const lines = report.entries.slice(0, MAX_LISTED_RECOVERIES).map(entry => {
    if (entry.kind === 'restored') return `• ${entry.file}\n   ${t('Restored from its temporary copy: check its metadata')}`;
    if (entry.kind === 'only_copy_kept') return `• ${entry.file}\n   ${t('Only copy left, to rename by hand: {temp}', { temp: entry.temp })}`;
    return `• ${entry.file}\n   ${t('Temporary copy kept as a precaution: {temp}', { temp: entry.temp })}`;
  });
  const more = report.entries.length - lines.length;
  if (more > 0) lines.push(tp('… and {count} more file (see the log)', more));
  const logLine = report.log_path
    ? t('Details saved in: {path}', { path: report.log_path })
    : t('The log file could not be written: {error}', { error: report.log_error ?? '' });
  const buttons = [{ label: t('OK'), value: 'ok', primary: true, cancel: true }];
  if (report.log_path) buttons.push({ label: t('Show log'), value: 'log' });
  const choice = await choiceDialog({
    title: t('Files to check after a failed write'),
    message: `${tp('{count} file was left in an unusual state by ExifTool. Nothing was deleted.', report.entries.length)}\n\n${lines.join('\n')}\n\n${logLine}`,
    buttons,
  });
  if (choice === 'log') {
    invoke('reveal_in_file_manager', { path: report.log_path }).catch(error => host?.showToast(String(error)));
  }
}

// Écrit tout ce qui attend dans les onglets éditeurs : les éléments d'une même photo sont réunis en une seule écriture. `includeLibrary` : aussi
// les visages en attente dans toute la photothèque (sinon, seuls ceux des photos déjà réécrites le sont, par le backend).
// Renvoie false si rien n'a été lancé alors que des modifications attendent (écriture déjà en cours, question annulée, file indisponible).
export async function applyPending(options = {}) {
  if (isWriteLocked()) return false;
  const merged = new Map();
  const sentBy = new Map(); // éditeur -> ses propres éléments (les copies fusionnées peuvent être retouchées par resolveFaceKeywordConflicts)
  for (const editor of editors) {
    if (!editor.isDirty() || (!followsSelection(editor) && !options.includeLibrary)) continue;
    const own = editor.pendingItems();
    sentBy.set(editor, own);
    for (const item of own) {
      merged.set(item.photo_id, { ...merged.get(item.photo_id), ...item });
    }
  }
  if (!merged.size) {
    lastWriteOk = true; // rien à écrire : rien n'empêche la fermeture
    return true;
  }
  // Keep isWriteLocked() true during conflict resolution without touching directWrites/queuedWrites,
  // and start runWrite synchronously before releasing preparingWrites so there is no unlocked gap.
  let writePromise = null;
  preparingWrites += 1;
  notifyLock();
  try {
    const items = await resolveFaceKeywordConflicts([...merged.values()]);
    if (!items) return false;
    writePromise = runWrite(items, options, sentBy);
  } finally {
    preparingWrites -= 1;
    notifyLock();
  }
  return await writePromise;
}

// Écrit directement des éléments déjà prêts (ex. « Effacer les données de visages ») : même circuit que « Appliquer ».
export const writeMetadataItems = (items, options) => runWrite(items, options);

const runWrite = (items, options = {}, sentBy = new Map()) => {
  const sourceSnapshot = options.sourceSnapshot ?? host?.captureViewSnapshot?.() ?? null;
  const sentIndex = sentBy.size
    ? new Map([...sentBy].map(([editor, own]) => [editor, new Map(own.map(item => [item.photo_id, item]))]))
    : null;
  // Record the submitted snapshot before runLocked so notifyLock() immediately sees that these edits are in flight.
  if (sentIndex) inFlightSentBy = sentIndex;
  const clearInFlight = () => {
    if (sentIndex && inFlightSentBy === sentIndex) {
      inFlightSentBy = null;
      notifyPendingChange();
    }
  };
  return runLocked(
    'apply_metadata_changes',
    { items },
    items.length,
    (result, error) => finishWrite(items, sentBy, result, error, sourceSnapshot, clearInFlight),
    options,
  ).then(
    outcome => {
      if (outcome === false) clearInFlight();
      return outcome;
    },
    error => {
      clearInFlight();
      throw error;
    },
  );
};

// Mot-clé d'une personne retiré à la main alors qu'un de ses visages reste sur la photo (spec §6.3) : Garder (le mot-clé reste) ou Passer le
// visage en inconnu (le mot-clé part avec le nom du visage). Renvoie les éléments à écrire, ou null si l'utilisateur annule.
async function resolveFaceKeywordConflicts(items) {
  const changes = items.filter(item => Array.isArray(item.keyword_ids)).map(item => ({ photo_id: item.photo_id, keyword_ids: item.keyword_ids }));
  if (!changes.length || !host.faceReadingEnabled?.()) return items;
  let conflicts;
  try {
    conflicts = await invoke('face_keyword_conflicts', { changes });
  } catch (error) {
    console.error('Vérification des mots-clés de personnes impossible', error);
    return items;
  }
  if (!conflicts.length) return items;
  const photos = new Set(conflicts.map(conflict => conflict.photo_id));
  const names = [...new Set(conflicts.map(conflict => conflict.name))];
  const choice = await choiceDialog({
    title: t('Keywords of people still on the photos'),
    message: tp('{count} photo still has a face of a person whose keyword is removed: {names}', photos.size, { names: names.slice(0, 5).join(', ') }),
    buttons: [
      { label: t('Keep'), value: 'keep', primary: true },
      { label: t('Set the face as unknown'), value: 'unknown' },
      { label: t('Cancel'), value: 'cancel', cancel: true },
    ],
  });
  if (choice === 'cancel') return null;
  const byPhoto = new Map(items.map(item => [item.photo_id, item]));
  if (choice === 'keep') {
    for (const conflict of conflicts) {
      const item = byPhoto.get(conflict.photo_id);
      if (item && !item.keyword_ids.includes(conflict.keyword_id)) item.keyword_ids = [...item.keyword_ids, conflict.keyword_id];
    }
    return items;
  }
  try {
    await invoke('set_faces_unknown', { faceIds: conflicts.flatMap(conflict => conflict.face_ids) });
  } catch (error) {
    host.showToast(String(error));
    return null;
  }
  // La base a changé tout de suite (le visage doit être inconnu avant l'écriture, qui en retire le nom) : section Personnes, calques et vue
  // Visages relus sans attendre la fin de l'écriture, ni dépendre de son lancement.
  host.refreshFaces?.();
  for (const conflict of conflicts) {
    const item = byPhoto.get(conflict.photo_id);
    if (item) item.faces = true;
  }
  return items;
}

// Photos renommées ou déplacées (`destinations` : ancien chemin -> nouveau) : les modifications en attente des onglets visent désormais le nouveau
// chemin (le backend refuse une photo dont l'identifiant et le chemin ne correspondent plus).
export function photosMoved(destinations) {
  for (const editor of editors) editor.photosMoved?.(destinations);
}

// Photos retirées du catalogue (supprimées, dossier supprimé, disparues du disque) : `paths` (Set). Leurs modifications en attente sont
// abandonnées : il n'y a plus de fichier où les écrire.
export function photosRemoved(paths) {
  for (const editor of editors) editor.photosRemoved?.(paths);
}

// Valeurs relues dans les fichiers écrits (mots-clés à plat, titre, description) : reportées dans les listes de photos de main.js.
export function publishWritten(written) {
  if (written.length) host.updatePhotoMetadata(written);
}

async function finishWrite(items, sentBy, result, error, sourceSnapshot = null, clearInFlight = null) {
  if (!result) {
    clearInFlight?.();
    if (error) host.showToast(t('Metadata writing failed: {error}', { error: String(error) }));
    return 'error';
  }
  // Keep inFlightSentBy active until every editor has updated its baseline, then clear it in finally.
  try {
    // Une erreur dans un onglet ne doit pas empêcher le reste du compte rendu (listes de photos, fenêtre d'échec avec « Retenter », message).
    for (const editor of editors) {
      try {
        editor.afterWrite(result, sentBy.get(editor) || []);
      } catch (afterError) {
        console.error('Mise à jour après écriture impossible', afterError);
      }
    }
  } finally {
    clearInFlight?.();
  }
  publishWritten([...result.written, ...(result.sibling_written ?? [])]);
  if (result.failed.length) {
    const failedIds = new Set(result.failed.map(failure => failure.photo_id));
    const isFailed = item => failedIds.has(item.photo_id);
    const retrySentBy = new Map([...sentBy].map(([editor, own]) => [editor, own.filter(isFailed)]));
    return await showFailureDialog(result, () => runWrite(items.filter(isFailed), { sourceSnapshot }, retrySentBy), { hasPendingEdits: true, sourceSnapshot });
  }
  if (result.cancelled) {
    host.showToast(t('Metadata writing stopped: {count} not processed', { count: result.cancelled }));
    return 'cancelled';
  }
  lastWriteOk = true;
  host.showToast(tp('Metadata written in {count} file', result.written.length));
  return 'ok';
}

const FAILURE_PAGE_SIZE = 50;

/** Formats a failure reason, translating sidecar conflicts into user-facing text. */
export function formatFailureError(failure) {
  if (failure?.sidecar_conflict) {
    return failure.sidecar_conflict.shared
      ? t('Value still read from shared sidecar “{name}”', { name: failure.sidecar_conflict.sidecar_name })
      : t('Value still read from sidecar “{name}”', { name: failure.sidecar_conflict.sidecar_name });
  }
  if (failure?.error?.startsWith('shared_sidecar_exif_orientation_conflict:')) {
    const sibling = failure.error.slice('shared_sidecar_exif_orientation_conflict:'.length);
    return t(
      'Cannot rotate via shared photo.xmp: “{sibling}” in the same folder has a different EXIF orientation, so a single tiff:Orientation tag cannot orient both files correctly. Switch to photo.ext.xmp naming in Settings > Metadata > XMP Sidecar, or store the two files in separate folders.',
      { sibling },
    );
  }
  return failure?.error ?? '';
}

function failureListDialog({ title, summary, pendingNote = '', failures, notes = [], buttons }) {
  return new Promise(resolve => {
    const modal = document.createElement('div');
    modal.className = 'modal';
    const card = document.createElement('div');
    card.className = 'modal-card keyword-dialog failure-dialog';
    card.setAttribute('role', 'dialog');
    card.setAttribute('aria-modal', 'true');

    const heading = document.createElement('h3');
    heading.textContent = title;
    const summaryEl = document.createElement('p');
    summaryEl.className = 'failure-summary';
    summaryEl.textContent = summary;
    card.append(heading, summaryEl);

    if (pendingNote) {
      const noteEl = document.createElement('p');
      noteEl.className = 'failure-pending-note';
      noteEl.textContent = pendingNote;
      card.append(noteEl);
    }

    const conflicts = failures.map(failure => failure.sidecar_conflict).filter(Boolean);
    if (conflicts.length) {
      const hasShared = conflicts.some(conflict => conflict.shared);
      const hasOwn = conflicts.some(conflict => !conflict.shared);
      const banner = document.createElement('p');
      banner.className = 'failure-sidecar-banner';
      banner.textContent = hasShared && hasOwn
        ? t('Sidecar conflict mixed help')
        : hasShared
          ? t('Sidecar conflict shared help')
          : t('Sidecar conflict own help');
      card.append(banner);
    }

    const list = document.createElement('ul');
    list.className = 'failure-list';
    card.append(list);

    let page = 0;
    const pageCount = Math.max(1, Math.ceil(failures.length / FAILURE_PAGE_SIZE));
    const paged = failures.length > FAILURE_PAGE_SIZE;
    let prevBtn = null;
    let nextBtn = null;
    let pageLabel = null;

    const renderPage = () => {
      const slice = failures.slice(page * FAILURE_PAGE_SIZE, (page + 1) * FAILURE_PAGE_SIZE);
      list.replaceChildren(...slice.map(failure => {
        const item = document.createElement('li');
        item.className = 'failure-item';
        const head = document.createElement('div');
        head.className = 'failure-item-head';
        const name = document.createElement('strong');
        name.className = 'failure-name';
        name.textContent = fileName(failure.path);
        head.append(name);
        if (failure.sidecar_conflict) {
          const reveal = document.createElement('button');
          reveal.type = 'button';
          reveal.className = 'failure-sidecar-btn';
          reveal.textContent = t('Show sidecar');
          reveal.title = failure.sidecar_conflict.sidecar_path;
          reveal.addEventListener('click', () => {
            invoke('reveal_in_file_manager', { path: failure.sidecar_conflict.sidecar_path }).catch(err => host?.showToast(String(err)));
          });
          head.append(reveal);
        }
        const errEl = document.createElement('div');
        errEl.className = 'failure-error';
        errEl.textContent = formatFailureError(failure);
        const pathEl = document.createElement('div');
        pathEl.className = 'failure-path';
        pathEl.textContent = failure.path;
        item.append(head, errEl, pathEl);
        return item;
      }));
      list.scrollTop = 0;
      if (paged && pageLabel && prevBtn && nextBtn) {
        pageLabel.textContent = t('Photo page {page} of {total}', { page: page + 1, total: pageCount });
        prevBtn.disabled = page <= 0;
        nextBtn.disabled = page >= pageCount - 1;
      }
    };

    if (paged) {
      const pager = document.createElement('div');
      pager.className = 'failure-pager';
      prevBtn = document.createElement('button');
      prevBtn.type = 'button';
      prevBtn.className = 'batch-page-button';
      prevBtn.textContent = '‹';
      prevBtn.title = t('Previous page');
      prevBtn.setAttribute('aria-label', prevBtn.title);
      prevBtn.addEventListener('click', () => { if (page > 0) { page -= 1; renderPage(); } });
      pageLabel = document.createElement('span');
      pageLabel.className = 'batch-page-label';
      nextBtn = document.createElement('button');
      nextBtn.type = 'button';
      nextBtn.className = 'batch-page-button';
      nextBtn.textContent = '›';
      nextBtn.title = t('Next page');
      nextBtn.setAttribute('aria-label', nextBtn.title);
      nextBtn.addEventListener('click', () => { if (page < pageCount - 1) { page += 1; renderPage(); } });
      pager.append(prevBtn, pageLabel, nextBtn);
      card.append(pager);
    }

    renderPage();

    for (const note of notes.filter(Boolean)) {
      const noteEl = document.createElement('p');
      noteEl.className = 'failure-note';
      noteEl.textContent = note;
      card.append(noteEl);
    }

    const actions = document.createElement('div');
    actions.className = 'keyword-dialog-actions';
    const close = value => {
      document.removeEventListener('keydown', onKeyDown, true);
      modal.remove();
      resolve(value);
    };
    const onKeyDown = event => {
      if (keepFocusInModal(modal, event) || event.key !== 'Escape') return;
      const cancelButton = buttons.find(button => button.cancel);
      event.preventDefault();
      event.stopPropagation();
      if (cancelButton) close(cancelButton.value);
    };
    let primaryElement = null;
    for (const button of buttons) {
      const element = document.createElement('button');
      element.type = 'button';
      element.textContent = button.label;
      if (button.primary) { element.classList.add('active'); primaryElement = element; }
      if (button.tone) element.classList.add(`tone-${button.tone}`);
      element.addEventListener('click', () => close(button.value));
      actions.append(element);
    }
    card.append(actions);
    modal.append(card);
    document.addEventListener('keydown', onKeyDown, true);
    (document.getElementById('app') || document.body).append(modal);
    (primaryElement || actions.firstElementChild)?.focus();
  });
}

// Window listing every failure of a batch (the end-of-task toast only has room for the first one). `notes`: lines added below (e.g. photos
// renamed because of a sidecar); `logPath`: offers to show that log file.
export async function showFailureDetails({ title, failures, notes = [], logPath = null }) {
  const buttons = [{ label: t('OK'), value: 'ok', primary: true, cancel: true }];
  if (logPath) buttons.push({ label: t('Show log'), value: 'log' });
  const choice = await failureListDialog({
    title,
    summary: tp('{count} failure', failures.length),
    failures,
    notes,
    buttons,
  });
  if (choice === 'log') invoke('reveal_in_file_manager', { path: logPath }).catch(error => host?.showToast(String(error)));
}

// "Details" button of an end-of-task toast that reports failures (null without failures): opens showFailureDetails.
export function failureDetailsAction(title, failures, extra = {}) {
  if (!failures?.length) return null;
  return { label: t('Details'), onClick: () => showFailureDetails({ title, failures, ...extra }) };
}

// `retry` relance l'opération pour les fichiers en échec (nouvelle application des modifications, ou nouvelle suppression du mot-clé).
export async function showFailureDialog(result, retry, { hasPendingEdits = true, sourceSnapshot = null } = {}) {
  const failedIds = new Set(result.failed.map(failure => failure.photo_id));
  const canDiscard = hasPendingEdits && editors.some(editor => editor.isDirty() && editor.targetIds().some(id => failedIds.has(id)));
  const buttons = [
    { label: t('Close'), value: 'close', cancel: true },
    ...(canDiscard ? [{ label: t('Discard changes'), value: 'discard', tone: 'red' }] : []),
    { label: t('Retry'), value: 'retry' },
    { label: t('Show failed files'), value: 'show', primary: true },
  ];
  const choice = await failureListDialog({
    title: t('Metadata could not be written to some files'),
    summary: t('{written} written · {failed} failed', { written: result.written.length, failed: result.failed.length }),
    pendingNote: canDiscard ? t('Changes to failed files remain pending.') : '',
    failures: result.failed,
    buttons,
  });
  if (choice === 'retry') {
    return await retry();
  }
  if (choice === 'discard') {
    for (const editor of editors) {
      if (editor.targetIds().some(id => failedIds.has(id))) editor.discard(failedIds);
    }
    return 'discard';
  }
  if (choice === 'show') {
    // Keep pending edits on failed files so the user can inspect, adjust, retry or discard them,
    // without wiping edits prepared on another selection while the write was running.
    for (const editor of editors) {
      if (followsSelection(editor) && editor.targetIds().some(id => failedIds.has(id))) editor.keepOnlyTargets?.(failedIds);
    }
    await host.showFailedFiles(result.failed.map(failure => failure.path), sourceSnapshot, { selectAll: true });
    return 'show';
  }
  return 'close';
}

// ---------------------------------------------------------------------------
// Changement de sélection et fermeture de l'application
// ---------------------------------------------------------------------------

// Mêmes identifiants (dans n'importe quel ordre) ; Set : les sélections peuvent compter des milliers de photos.
function sameIds(ids, others) {
  if (ids.length !== others.length) return false;
  const set = new Set(others);
  return ids.every(id => set.has(id));
}

// Appelée par un onglet avant de se recharger pour la sélection `currentIds` : si des modifications en attente (d'un onglet ou de l'autre) visent
// une autre sélection, demande Appliquer / Ignorer / Annuler (revenir à la sélection précédente). Renvoie « cancel » si la sélection précédente
// est rétablie (l'onglet ne doit pas se recharger), « proceed » sinon. Une seule question à la fois, partagée par les onglets.
export function resolvePendingSelection(currentIds) {
  if (pendingPrompt) return pendingPrompt;
  const stale = editors.filter(editor => followsSelection(editor) && hasEditorUnsentEdits(editor) && !sameIds(editor.targetIds(), currentIds));
  if (!stale.length) return Promise.resolve('proceed');
  pendingPrompt = (async () => {
    // « Annuler » rétablit la sélection visée par les modifications en attente : seulement si tous les onglets concernés visent les mêmes
    // photos (sinon l'un d'eux reposerait aussitôt la question, pour les siennes).
    const targets = stale[0].targetIds();
    const oneTarget = stale.every(editor => sameIds(editor.targetIds(), targets));
    const previousIndices = oneTarget ? host.findIndicesByPhotoIds(targets) : null;
    const locked = isWriteLocked();
    promptOpen = true;
    let decision;
    try {
      decision = await askPendingDecision(previousIndices !== null, locked);
    } finally {
      promptOpen = false;
    }
    if (decision === 'cancel' && previousIndices) {
      host.setSelectionIndices(previousIndices);
      return 'cancel';
    }
    if (decision === 'apply') {
      // Écriture non lancée (question des personnes annulée, file indisponible…) : les modifications sont gardées, comme pour « Annuler ».
      const outcome = await applyPending();
      if (outcome === false || outcome === 'show') {
        if (outcome === false && previousIndices) host.setSelectionIndices(previousIndices);
        return 'cancel';
      }
      if (outcome !== 'ok' && outcome !== 'queued' && outcome !== 'discard' && hasSelectionEdits()) {
        if (previousIndices) host.setSelectionIndices(previousIndices);
        return 'cancel';
      }
    } else {
      for (const editor of stale) editor.discard();
    }
    return 'proceed';
  })();
  return pendingPrompt.finally(() => { pendingPrompt = null; });
}

// `canCancel` : la sélection précédente peut être retrouvée. `locked` : une écriture est déjà en cours, on ne peut pas en lancer une autre.
async function askPendingDecision(canCancel, locked) {
  if (!locked && isAutoApply()) return 'apply';
  const buttons = [];
  if (!locked) buttons.push({ label: t('Write to files'), value: 'apply', primary: true });
  // Première question : on propose de ne plus la poser (écriture automatique), sans l'imposer.
  const offerAuto = !locked && !wasAutoApplyOffered();
  if (offerAuto) buttons.push({ label: t('Always write automatically'), value: 'auto' });
  buttons.push({ label: t('Ignore'), value: 'ignore', primary: locked });
  if (canCancel) buttons.push({ label: t('Cancel'), value: 'cancel', cancel: true });
  const decision = await choiceDialog({
    title: t('Pending changes'),
    message: t(locked
      ? 'Keyword, title or description changes are not written to the files yet, and another write is in progress. Ignore them?'
      : 'Keyword, title or description changes are not written to the files yet. Apply them before changing the selection?'),
    buttons,
  });
  if (offerAuto) localStorage.setItem(AUTO_APPLY_ASKED_STORAGE_KEY, 'true');
  if (decision === 'auto') {
    setAutoApply(true);
    return 'apply';
  }
  return decision;
}

// Ce qui reste à écrire, pour la fenêtre de fermeture : seuls les types de métadonnées en attente, chacun avec son nombre de photos, ex.
// « mots-clés (10) et visages (5) ».
function pendingSummary() {
  const kinds = [
    { field: 'keyword_ids', label: 'keywords' },
    { field: 'title', label: 'titles' },
    { field: 'description', label: 'descriptions' },
    { field: 'faces', label: 'faces' },
    { field: 'gps', label: 'locations' },
  ];
  const photos = new Map(kinds.map(kind => [kind.field, new Set()]));
  for (const editor of editors) {
    for (const item of unsentItems(editor)) {
      for (const kind of kinds) if (item[kind.field] !== undefined) photos.get(kind.field).add(item.photo_id);
    }
  }
  const parts = kinds.filter(kind => photos.get(kind.field).size > 0).map(kind => `${t(kind.label)} (${photos.get(kind.field).size})`);
  if (parts.length <= 1) return parts.join('');
  return `${parts.slice(0, -1).join(', ')} ${t('and')} ${parts.at(-1)}`;
}

// Fermeture de l'application (appelée par main.js) : renvoie true si elle peut se poursuivre. Des modifications non écrites donnent lieu à
// Écrire dans les fichiers / Abandonner les modifications / Annuler ; une écriture en cours à une confirmation, car quitter l'interrompt.
export async function confirmCloseWithPendingEdits() {
  if (!host) return true;
  if (promptOpen || closing) return false; // une question est déjà posée, ou l'écriture finale est en cours : on la laisse finir
  const locked = isWriteLocked();
  const dirty = hasPendingEdits();
  if (!dirty && !locked) return true;
  promptOpen = true;
  let decision;
  try {
    if (!dirty) {
      const choice = await choiceDialog({
        title: t('Metadata writing in progress'),
        message: t('Quitting now interrupts the writing of metadata into the files. Quit anyway?'),
        buttons: [
          { label: t('Cancel'), value: 'cancel', cancel: true },
          { label: t('Quit'), value: 'quit' },
        ],
      });
      return choice === 'quit';
    }
    if (!locked && isAutoApply()) {
      decision = 'apply';
    } else {
      const buttons = [];
      if (!locked) buttons.push({ label: t('Write to files'), value: 'apply', primary: true, tone: 'blue' });
      buttons.push({ label: t('Discard changes'), value: 'quit', primary: locked, tone: 'red' });
      buttons.push({ label: t('Cancel'), value: 'cancel', cancel: true });
      decision = await choiceDialog({
        title: t('Pending changes'),
        message: t(locked
          ? 'Some photos have pending writes of {list}, and another write is in progress. Quit anyway?'
          : 'Some photos have pending writes of {list}. Apply them before quitting?', { list: pendingSummary() }),
        buttons,
      });
    }
  } finally {
    promptOpen = false;
  }
  if (decision === 'quit') {
    // Abandon : les mots-clés, titres et descriptions en attente sont simplement perdus ; les visages retrouvent ceux de leurs fichiers (comme en
    // quittant la vue Visages). Pas pendant une écriture en cours : elle s'occupe déjà de ces visages.
    if (locked) return true;
    closing = true;
    try {
      await invoke('discard_pending_face_writes');
      return true;
    } catch (error) {
      host.showToast(String(error)); // la fenêtre reste ouverte : l'abandon peut être retenté
      return false;
    } finally {
      closing = false;
    }
  }
  if (decision !== 'apply') return false;
  // Écriture directe (jamais par la file, qui serait interrompue par la fermeture) ; la fenêtre reste ouverte si elle ne réussit pas entièrement.
  // Pendant ce temps (question des personnes, écriture, fenêtre d'échec), une nouvelle demande de fermeture est ignorée.
  closing = true;
  try {
    lastWriteOk = false;
    await applyPending({ forceDirect: true, includeLibrary: true });
    return lastWriteOk;
  } finally {
    closing = false;
  }
}
