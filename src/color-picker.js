// Lightweight DOM/CSS color picker popover replacing native <input type="color"> (avoids WebView2 native dialog freezes on Windows).

const HEX_RE = /^#?[0-9a-f]{6}$/i;
const clamp01 = n => Math.max(0, Math.min(1, n));

function hexToHsv(hex) {
  const clean = hex.startsWith('#') ? hex.slice(1) : hex;
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
  let h = 0;
  if (d !== 0) {
    if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) * 60;
    else if (max === g) h = ((b - r) / d + 2) * 60;
    else h = ((r - g) / d + 4) * 60;
  }
  return { h, s: max === 0 ? 0 : d / max, v: max };
}

function hsvToHex(h, s, v) {
  const hh = ((h % 360) + 360) % 360;
  const c = v * s;
  const x = c * (1 - Math.abs(((hh / 60) % 2) - 1));
  const m = v - c;
  const [r1, g1, b1] =
    hh < 60 ? [c, x, 0] : hh < 120 ? [x, c, 0] : hh < 180 ? [0, c, x] :
    hh < 240 ? [0, x, c] : hh < 300 ? [x, 0, c] : [c, 0, x];
  const toHex = n => Math.round((n + m) * 255).toString(16).padStart(2, '0');
  return `#${toHex(r1)}${toHex(g1)}${toHex(b1)}`;
}

let popover = null;
let svBox = null, svThumb = null, hueBar = null, hueThumb = null, preview = null, hexInput = null;
let anchorBtn = null;
let state = { h: 0, s: 1, v: 1 };
let callbacks = { onInput: null, onChange: null };

function syncPopoverUI({ updateInput = true } = {}) {
  const hex = hsvToHex(state.h, state.s, state.v);
  svBox.style.backgroundColor = `hsl(${Math.round(state.h)}, 100%, 50%)`;
  svThumb.style.left = `${state.s * 100}%`;
  svThumb.style.top = `${(1 - state.v) * 100}%`;
  hueThumb.style.left = `${(state.h / 360) * 100}%`;
  preview.style.background = hex;
  if (updateInput) hexInput.value = hex;
  return hex;
}

function positionPopover() {
  if (!popover || popover.hidden || !anchorBtn) return;
  const margin = 8;
  const anchor = anchorBtn.getBoundingClientRect();
  const rect = popover.getBoundingClientRect();
  const left = Math.max(margin, Math.min(anchor.right - rect.width, window.innerWidth - rect.width - margin));
  let top = anchor.bottom + 6;
  if (top + rect.height > window.innerHeight - margin) {
    top = Math.max(margin, anchor.top - rect.height - 6);
  }
  popover.style.left = `${Math.round(left)}px`;
  popover.style.top = `${Math.round(top)}px`;
}

function bindDrag(element, onMove) {
  let dragging = false;
  const apply = event => {
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    onMove(clamp01((event.clientX - rect.left) / rect.width), clamp01((event.clientY - rect.top) / rect.height));
    const hex = syncPopoverUI();
    callbacks.onInput?.(hex);
  };
  element.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    dragging = true;
    element.setPointerCapture(event.pointerId);
    apply(event);
  });
  element.addEventListener('pointermove', event => { if (dragging) apply(event); });
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    callbacks.onChange?.(hsvToHex(state.h, state.s, state.v));
  };
  element.addEventListener('pointerup', finish);
  element.addEventListener('lostpointercapture', finish);
}

function ensurePopover() {
  if (popover) return;
  popover = document.createElement('div');
  popover.className = 'color-picker-popover';
  popover.setAttribute('role', 'dialog');
  popover.hidden = true;

  svBox = document.createElement('div');
  svBox.className = 'color-picker-sv';
  svThumb = document.createElement('div');
  svThumb.className = 'color-picker-thumb';
  svBox.append(svThumb);

  hueBar = document.createElement('div');
  hueBar.className = 'color-picker-hue';
  hueThumb = document.createElement('div');
  hueThumb.className = 'color-picker-hue-thumb';
  hueBar.append(hueThumb);

  const row = document.createElement('div');
  row.className = 'color-picker-row';
  preview = document.createElement('span');
  preview.className = 'color-picker-preview';
  hexInput = document.createElement('input');
  hexInput.type = 'text';
  hexInput.className = 'color-picker-hex';
  hexInput.maxLength = 7;
  hexInput.spellcheck = false;
  hexInput.autocomplete = 'off';
  hexInput.setAttribute('aria-label', 'Hex');
  row.append(preview, hexInput);

  popover.append(svBox, hueBar, row);
  document.body.append(popover);

  bindDrag(svBox, (x, y) => { state.s = x; state.v = 1 - y; });
  bindDrag(hueBar, x => { state.h = x * 360; });

  hexInput.addEventListener('input', () => {
    const raw = hexInput.value.trim();
    if (!HEX_RE.test(raw)) return;
    const hex = (raw.startsWith('#') ? raw : `#${raw}`).toLowerCase();
    state = hexToHsv(hex);
    syncPopoverUI({ updateInput: false });
    callbacks.onInput?.(hex);
  });
  const commitHex = () => {
    const raw = hexInput.value.trim();
    if (HEX_RE.test(raw)) {
      const hex = (raw.startsWith('#') ? raw : `#${raw}`).toLowerCase();
      state = hexToHsv(hex);
      syncPopoverUI();
      callbacks.onChange?.(hex);
    } else {
      syncPopoverUI();
    }
  };
  hexInput.addEventListener('change', commitHex);
  hexInput.addEventListener('keydown', event => {
    if (event.key === 'Enter') { event.preventDefault(); commitHex(); closeColorPicker(); }
  });

  document.addEventListener('pointerdown', event => {
    if (popover.hidden) return;
    const target = event.target;
    if (target instanceof Node && !popover.contains(target) && !anchorBtn?.contains(target)) closeColorPicker();
  }, true);
  window.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || popover.hidden) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    const btn = anchorBtn;
    closeColorPicker();
    btn?.focus();
  }, true);
  window.addEventListener('resize', positionPopover);
  document.addEventListener('scroll', positionPopover, true);
}

/** Opens (or toggles closed) the custom color popover anchored to `button`. */
export function openColorPicker(button, initialColor, { onInput, onChange } = {}) {
  ensurePopover();
  if (!popover.hidden && anchorBtn === button) {
    closeColorPicker();
    return;
  }
  closeColorPicker();
  anchorBtn = button;
  callbacks = { onInput, onChange };
  state = hexToHsv(HEX_RE.test(initialColor) ? initialColor : '#1e72ad');
  popover.setAttribute('aria-label', button.getAttribute('aria-label') || 'Color');
  syncPopoverUI();
  popover.hidden = false;
  button.setAttribute('aria-expanded', 'true');
  positionPopover();
}

/** Closes the color popover if open. */
export function closeColorPicker() {
  if (!popover || popover.hidden) return;
  popover.hidden = true;
  anchorBtn?.setAttribute('aria-expanded', 'false');
  anchorBtn = null;
  callbacks = { onInput: null, onChange: null };
}
