// Settings modal tab switching and live header search across all tabs (including disabled features).
import { t, normalizeSearch, onLanguageChange } from './i18n.js';

let modal = null;
let body = null;
let searchInput = null;
let clearButton = null;
let emptyMessage = null;
let tabButtons = [];
let tabPanes = [];
let activeTab = 'general';

function tabLabel(tabId) {
  const btn = tabButtons.find(button => button.dataset.tab === tabId);
  const labelEl = btn?.querySelector('[data-i18n]');
  return labelEl ? t(labelEl.dataset.i18n) : '';
}

function showTab(tabId) {
  activeTab = tabId;
  for (const btn of tabButtons) {
    const active = btn.dataset.tab === tabId;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', String(active));
  }
  for (const pane of tabPanes) {
    const active = pane.id === `settings-tab-${tabId}`;
    pane.classList.toggle('active', active);
    pane.hidden = !active;
  }
  if (body) body.scrollTop = 0;
}

// Collects all searchable text for an element: visible text, tooltips, option labels, and data-search-keywords.
function collectItemText(element) {
  const parts = [element.textContent || ''];
  if (element.dataset.searchKeywords) parts.push(element.dataset.searchKeywords);
  const withTips = [element, ...element.querySelectorAll('[title], [data-tooltip], option')];
  for (const node of withTips) {
    const tip = node.getAttribute('title') || node.getAttribute('data-tooltip');
    if (tip) parts.push(tip);
    if (node.tagName === 'OPTION' && node.textContent) parts.push(node.textContent);
  }
  return normalizeSearch(parts.join(' '));
}

// Nearest preceding <h4> inside a conditional container (Model, Detection, Recognition, People, Analysis, Search, Storage...).
function findSubheading(item, section) {
  const container = item.closest('[data-parent-toggle]');
  if (!container || !section.contains(container)) return null;
  let cursor = item;
  while (cursor && cursor !== container) {
    let prev = cursor.previousElementSibling;
    while (prev) {
      if (prev.tagName === 'H4') return prev;
      prev = prev.previousElementSibling;
    }
    cursor = cursor.parentElement;
  }
  return null;
}

function clearSearchClasses() {
  modal.classList.remove('settings-searching');
  for (const el of modal.querySelectorAll('.settings-search-hidden')) el.classList.remove('settings-search-hidden');
  for (const el of modal.querySelectorAll('.settings-search-reveal')) el.classList.remove('settings-search-reveal');
  for (const el of modal.querySelectorAll('.settings-search-inactive')) el.classList.remove('settings-search-inactive');
  for (const btn of tabButtons) {
    btn.classList.remove('has-matches', 'search-empty');
    const countEl = btn.querySelector('.settings-tab-count');
    if (countEl) countEl.textContent = '';
  }
  if (emptyMessage) emptyMessage.hidden = true;
}

function applySearch() {
  if (!modal || !searchInput) return;
  const rawQuery = searchInput.value.trim();
  if (clearButton) clearButton.hidden = rawQuery.length === 0;
  clearSearchClasses();
  if (!rawQuery) {
    showTab(activeTab);
    return;
  }

  const words = normalizeSearch(rawQuery).split(/\s+/).filter(Boolean);
  modal.classList.add('settings-searching');
  let totalMatches = 0;

  for (const pane of tabPanes) {
    const tabId = pane.id.replace('settings-tab-', '');
    const tabTitle = tabLabel(tabId);
    const tabSearch = normalizeSearch(tabTitle);
    let paneMatches = 0;

    for (const section of pane.querySelectorAll(':scope > .settings-section')) {
      const cardTitleEl = section.querySelector(':scope > .settings-card-head > h4, :scope > h4');
      const cardDescEl = section.querySelector(':scope > .settings-card-desc');
      const crumbBtn = section.querySelector(':scope > .settings-card-head > .settings-search-crumb, :scope > .settings-plain-crumb-row > .settings-search-crumb');
      if (crumbBtn) {
        crumbBtn.textContent = tabTitle;
        crumbBtn.dataset.targetTab = tabId;
      }

      const sectionContext = normalizeSearch([
        tabSearch,
        cardTitleEl?.textContent || '',
        cardDescEl?.textContent || '',
        section.dataset.searchKeywords || '',
      ].join(' '));

      const items = [...section.querySelectorAll('[data-search-item]')];
      const matchedContainers = new Set();
      const matchedSubheadings = new Set();
      let sectionMatches = 0;

      for (const item of items) {
        const subheading = findSubheading(item, section);
        const fullText = `${sectionContext} ${subheading ? normalizeSearch(subheading.textContent || '') : ''} ${collectItemText(item)}`;
        const match = words.every(word => fullText.includes(word));
        item.classList.toggle('settings-search-hidden', !match);
        if (!match) continue;

        sectionMatches += 1;
        if (subheading) matchedSubheadings.add(subheading);

        const parentContainer = item.closest('[data-parent-toggle]');
        if (parentContainer && section.contains(parentContainer)) {
          matchedContainers.add(parentContainer);
          const toggleId = parentContainer.dataset.parentToggle;
          const toggleItem = toggleId ? document.getElementById(toggleId)?.closest('[data-search-item]') : null;
          if (toggleItem) toggleItem.classList.remove('settings-search-hidden');
        }
      }

      // Reveal disabled conditional blocks that contain matches, dimmed with a "Feature disabled" badge.
      for (const container of section.querySelectorAll('[data-parent-toggle]')) {
        const hasMatches = matchedContainers.has(container);
        if (!hasMatches) continue;
        const toggleId = container.dataset.parentToggle;
        const toggle = toggleId ? document.getElementById(toggleId) : null;
        const isDisabled = container.hasAttribute('hidden') || (toggle && !toggle.checked);
        container.classList.add('settings-search-reveal');
        container.classList.toggle('settings-search-inactive', Boolean(isDisabled));
      }

      // Hide subheadings that have no matching items underneath.
      for (const sub of section.querySelectorAll('[data-parent-toggle] > h4')) {
        sub.classList.toggle('settings-search-hidden', !matchedSubheadings.has(sub));
      }
      // Hide standalone status/help paragraphs in sections with matches only when searching, if they belong to hidden subheadings.
      for (const note of section.querySelectorAll('[data-parent-toggle] > p.setting-help')) {
        const sub = findSubheading(note, section);
        note.classList.toggle('settings-search-hidden', Boolean(sub && !matchedSubheadings.has(sub)));
      }

      section.classList.toggle('settings-search-hidden', sectionMatches === 0);
      paneMatches += sectionMatches;
    }

    pane.classList.toggle('settings-search-hidden', paneMatches === 0);
    const btn = tabButtons.find(button => button.dataset.tab === tabId);
    if (btn) {
      btn.classList.toggle('has-matches', paneMatches > 0);
      btn.classList.toggle('search-empty', paneMatches === 0);
      const countEl = btn.querySelector('.settings-tab-count');
      if (countEl) countEl.textContent = paneMatches > 0 ? String(paneMatches) : '';
    }
    totalMatches += paneMatches;
  }

  if (emptyMessage) {
    emptyMessage.hidden = totalMatches > 0;
    if (totalMatches === 0) emptyMessage.textContent = t('No setting matches “{query}”', { query: rawQuery });
  }
}

export function resetSettingsSearch() {
  if (!searchInput) return;
  if (searchInput.value) {
    searchInput.value = '';
    applySearch();
  }
}

export function initSettingsSearch() {
  modal = document.getElementById('settings-modal');
  if (!modal) return;
  body = modal.querySelector('.modal-body');
  searchInput = document.getElementById('settings-search-input');
  clearButton = document.getElementById('settings-search-clear');
  emptyMessage = document.getElementById('settings-search-empty');
  tabButtons = [...modal.querySelectorAll('.settings-tab-btn')];
  tabPanes = [...modal.querySelectorAll('.settings-tab-pane')];

  for (const button of tabButtons) {
    button.addEventListener('click', () => {
      resetSettingsSearch();
      showTab(button.dataset.tab);
    });
  }

  // Clicking a card's tab breadcrumb jumps to that tab and scrolls the card into view.
  modal.addEventListener('click', event => {
    const crumb = event.target instanceof Element ? event.target.closest('.settings-search-crumb') : null;
    if (!crumb) return;
    const section = crumb.closest('.settings-section');
    const targetTab = crumb.dataset.targetTab;
    resetSettingsSearch();
    const targetBtn = tabButtons.find(btn => btn.dataset.tab === targetTab);
    if (targetBtn) targetBtn.click();
    requestAnimationFrame(() => section?.scrollIntoView({ block: 'nearest' }));
  });

  searchInput?.addEventListener('input', applySearch);
  clearButton?.addEventListener('click', () => {
    resetSettingsSearch();
    searchInput?.focus();
  });

  // If the user enables a disabled feature directly from the search results, drop the dimmed state immediately.
  for (const toggleId of ['face-detection-toggle', 'semantic-toggle', 'privacy-enabled-toggle']) {
    document.getElementById(toggleId)?.addEventListener('change', () => {
      if (searchInput?.value.trim()) applySearch();
    });
  }

  // Capture-phase shortcuts while Settings is the topmost modal: Ctrl/Cmd+F focuses search, Esc clears non-empty search before closing.
  window.addEventListener('keydown', event => {
    if (modal.classList.contains('hidden')) return;
    const topModal = [...document.querySelectorAll('.modal:not(.hidden)')].at(-1);
    if (topModal !== modal) return;

    if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      event.stopImmediatePropagation();
      searchInput?.focus();
      searchInput?.select();
      return;
    }

    if (event.key === 'Escape' && searchInput && searchInput.value.trim() !== '') {
      event.preventDefault();
      event.stopImmediatePropagation();
      resetSettingsSearch();
      searchInput.focus();
    }
  }, true);

  onLanguageChange(() => {
    if (searchInput?.value.trim()) applySearch();
  });
}
