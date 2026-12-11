// Global custom tooltips replacing native OS `title` tooltips so they match the app's font, size, and theme.
// On hover, `title` is temporarily moved to `data-tooltip` (and restored on mouseout) so existing code reading/writing
// `element.title` or `data-i18n-title` continues to work without triggering the native browser tooltip.
import './tooltip.css';

const SHOW_DELAY_MS = 450;
const CURSOR_OFFSET_X = 12;
const CURSOR_OFFSET_Y = 18;
const VIEWPORT_MARGIN = 8;

let tooltipEl = null;
let hoveredTarget = null;
let showTimer = 0;
let lastPointer = { x: 0, y: 0 };
let initialized = false;
// Tracks title mutations made by this module (removal on hover, restore on hide) so MutationObserver ignores them.
const suppressedMutations = new WeakMap();

function suppressNextTitleMutation(element) {
  suppressedMutations.set(element, (suppressedMutations.get(element) || 0) + 1);
}

function removeTitleAttribute(element) {
  suppressNextTitleMutation(element);
  element.removeAttribute('title');
}

function appendInlineFormatting(container, text) {
  // Match **bold**, *italic*, or `key` (<kbd>); non-space boundaries on *italic* keep arithmetic like `2 * 3` literal.
  const pattern = /\*\*([^\n]+?)\*\*|\*([^\s*\n](?:[^\n*]*[^\s*\n])?)\*|`([^`\n]+)`/g;
  let lastIndex = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      container.append(document.createTextNode(text.slice(lastIndex, match.index)));
    }
    const tag = match[1] !== undefined ? 'strong' : (match[2] !== undefined ? 'em' : 'kbd');
    const el = document.createElement(tag);
    el.textContent = match[1] ?? match[2] ?? match[3];
    container.append(el);
    lastIndex = pattern.lastIndex;
  }
  if (lastIndex < text.length) {
    container.append(document.createTextNode(text.slice(lastIndex)));
  }
}

function renderTooltipContent(container, text) {
  container.textContent = '';
  const lines = text.split(/\r?\n/);
  let list = null;
  let needsBreak = false;

  for (const line of lines) {
    if (/^\s*---\s*$/.test(line)) {
      list = null;
      needsBreak = false;
      container.append(document.createElement('hr'));
      continue;
    }

    const bulletMatch = line.match(/^\s*[-•]\s+(.+)$/);
    if (bulletMatch) {
      if (!list) {
        list = document.createElement('ul');
        container.append(list);
      }
      const li = document.createElement('li');
      appendInlineFormatting(li, bulletMatch[1]);
      list.append(li);
      needsBreak = false;
      continue;
    }

    list = null;
    if (needsBreak) {
      container.append(document.createElement('br'));
    }
    if (line.length > 0) {
      appendInlineFormatting(container, line);
    }
    needsBreak = true;
  }
}

function cancelScheduledShow() {
  if (showTimer) {
    clearTimeout(showTimer);
    showTimer = 0;
  }
}

function takeTitle(element) {
  const title = element.getAttribute('title');
  if (title) {
    element.setAttribute('data-tooltip', title);
    removeTitleAttribute(element);
    return title;
  }
  return element.getAttribute('data-tooltip') || '';
}

function restoreTitle(element) {
  if (!element) return;
  const text = element.getAttribute('data-tooltip');
  if (text !== null) {
    if (!element.hasAttribute('title')) {
      suppressNextTitleMutation(element);
      element.setAttribute('title', text);
    }
    element.removeAttribute('data-tooltip');
  }
}

function positionTooltip() {
  if (!tooltipEl || tooltipEl.hidden) return;
  const rect = tooltipEl.getBoundingClientRect();
  let left = lastPointer.x + CURSOR_OFFSET_X;
  let top = lastPointer.y + CURSOR_OFFSET_Y;

  if (left + rect.width + VIEWPORT_MARGIN > window.innerWidth) {
    left = lastPointer.x - rect.width - CURSOR_OFFSET_X;
  }
  if (top + rect.height + VIEWPORT_MARGIN > window.innerHeight) {
    top = lastPointer.y - rect.height - CURSOR_OFFSET_X;
  }

  left = Math.max(VIEWPORT_MARGIN, Math.min(left, window.innerWidth - rect.width - VIEWPORT_MARGIN));
  top = Math.max(VIEWPORT_MARGIN, Math.min(top, window.innerHeight - rect.height - VIEWPORT_MARGIN));
  tooltipEl.style.left = `${Math.round(left)}px`;
  tooltipEl.style.top = `${Math.round(top)}px`;
}

function showTooltip(text) {
  if (!tooltipEl || !text) return;
  renderTooltipContent(tooltipEl, text);
  tooltipEl.classList.remove('visible');
  tooltipEl.hidden = false;
  positionTooltip();
  tooltipEl.classList.add('visible');
}

function hideTooltip() {
  cancelScheduledShow();
  restoreTitle(hoveredTarget);
  hoveredTarget = null;
  if (!tooltipEl) return;
  tooltipEl.classList.remove('visible');
  tooltipEl.hidden = true;
}

function scheduleShow() {
  cancelScheduledShow();
  showTimer = setTimeout(() => {
    showTimer = 0;
    if (!hoveredTarget || !hoveredTarget.isConnected) {
      hideTooltip();
      return;
    }
    const text = takeTitle(hoveredTarget);
    if (!text) {
      hideTooltip();
      return;
    }
    showTooltip(text);
  }, SHOW_DELAY_MS);
}

/** Installs global custom tooltip listeners once. */
export function initTooltips() {
  if (initialized) return;
  initialized = true;

  tooltipEl = document.createElement('div');
  tooltipEl.id = 'app-tooltip';
  tooltipEl.className = 'app-tooltip';
  tooltipEl.setAttribute('role', 'tooltip');
  tooltipEl.hidden = true;
  document.body.append(tooltipEl);

  document.addEventListener('mouseover', event => {
    const target = event.target instanceof Element ? event.target.closest('[title], [data-tooltip]') : null;
    if (target === hoveredTarget) return;
    hideTooltip();
    if (!target) return;
    const text = takeTitle(target);
    if (!text) return;
    hoveredTarget = target;
    lastPointer = { x: event.clientX, y: event.clientY };
    scheduleShow();
  });

  document.addEventListener('mouseout', event => {
    if (!hoveredTarget) return;
    if (event.relatedTarget instanceof Node && hoveredTarget.contains(event.relatedTarget)) return;
    hideTooltip();
  });

  document.addEventListener('mousemove', event => {
    lastPointer = { x: event.clientX, y: event.clientY };
    if (hoveredTarget && !hoveredTarget.isConnected) hideTooltip();
  });

  document.addEventListener('mousedown', hideTooltip, true);
  document.addEventListener('keydown', hideTooltip, true);
  document.addEventListener('wheel', hideTooltip, { capture: true, passive: true });
  document.addEventListener('scroll', hideTooltip, { capture: true, passive: true });
  window.addEventListener('blur', hideTooltip);

  // Handles `element.title = ...` updated asynchronously while the element is already hovered (e.g. file-dates.js)
  const observer = new MutationObserver(mutations => {
    for (const mutation of mutations) {
      if (mutation.type !== 'attributes' || mutation.attributeName !== 'title') continue;
      const target = mutation.target;
      if (!(target instanceof Element)) continue;
      const suppressed = suppressedMutations.get(target) || 0;
      if (suppressed > 0) {
        suppressedMutations.set(target, suppressed - 1);
        continue;
      }
      if (target !== hoveredTarget && !target.matches(':hover')) continue;
      if (hoveredTarget && target !== hoveredTarget && target.contains(hoveredTarget)) continue;

      const title = target.getAttribute('title');
      if (title) {
        target.setAttribute('data-tooltip', title);
        removeTitleAttribute(target);
        if (target === hoveredTarget) {
          if (!tooltipEl.hidden) showTooltip(title);
          else scheduleShow();
        } else {
          hideTooltip();
          hoveredTarget = target;
          scheduleShow();
        }
      } else {
        target.removeAttribute('data-tooltip');
        if (target === hoveredTarget) hideTooltip();
      }
    }
  });
  observer.observe(document.body, { attributes: true, attributeFilter: ['title'], subtree: true });
}
