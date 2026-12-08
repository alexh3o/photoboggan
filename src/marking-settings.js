// Paramètres > Métadonnées > Marquage : utilisation des couleurs et du fanion pick (pick / rejet).
// Désactivée, une fonction reste lue dans les fichiers (la base la conserve) mais n'est plus affichée ni modifiable : le CSS masque ses contrôles
// et indicateurs (classes no-color-labels / no-pick-labels sur <body>), et main.js ignore ses raccourcis et ses filtres.
// Réglages mémorisés localement : couleurs activées par défaut, pick désactivé par défaut.

import { readBool } from './settings-defaults.js';

const COLOR_STORAGE_KEY ='colorLabelEnabled';
const PICK_STORAGE_KEY = 'pickLabelEnabled';

let colorEnabled = readBool(COLOR_STORAGE_KEY);
let pickEnabled = readBool(PICK_STORAGE_KEY);
const listeners = [];

export const isColorEnabled = () => colorEnabled;
export const isPickEnabled = () => pickEnabled;

// `listener()` est appelé après chaque changement (main.js vide alors les filtres devenus invisibles et rafraîchit les contrôles).
export function onMarkingSettingsChange(listener) {
  listeners.push(listener);
}

function applyClasses() {
  document.body.classList.toggle('no-color-labels', !colorEnabled);
  document.body.classList.toggle('no-pick-labels', !pickEnabled);
}

export function setColorEnabled(enabled) {
  colorEnabled = Boolean(enabled);
  localStorage.setItem(COLOR_STORAGE_KEY, String(colorEnabled));
  const checkbox = document.getElementById('color-label-toggle');
  if (checkbox) checkbox.checked = colorEnabled;
  applyClasses();
  for (const listener of listeners) listener();
}

export function setPickEnabled(enabled) {
  pickEnabled = Boolean(enabled);
  localStorage.setItem(PICK_STORAGE_KEY, String(pickEnabled));
  const checkbox = document.getElementById('pick-label-toggle');
  if (checkbox) checkbox.checked = pickEnabled;
  applyClasses();
  for (const listener of listeners) listener();
}

export function initMarkingSettings() {
  applyClasses();
  const bind = (id, get, set) => {
    const checkbox = document.getElementById(id);
    if (!checkbox) return;
    checkbox.checked = get();
    checkbox.addEventListener('change', () => set(checkbox.checked));
  };
  bind('color-label-toggle', isColorEnabled, setColorEnabled);
  bind('pick-label-toggle', isPickEnabled, setPickEnabled);
}
