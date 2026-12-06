// Página de versiones: lee las releases de GitHub (las notas de cada release, en Markdown).
const VISIBLE_RELEASES = 3;
let showOlder = false;
let releases = [];

function escapeHtml(text) {
  return (text || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#039;');
}

// Subconjunto de Markdown en línea: `código`, **negrita**, *cursiva*, [enlaces](https://…) y URLs sueltas.
function inline(text) {
  return escapeHtml(text)
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^*])\*([^*\s][^*]*)\*/g, '$1<em>$2</em>')
    .replace(/\[([^\]]+)\]\((https:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>')
    .replace(/(^|[\s(])(https:\/\/[^\s<)]+)/g, '$1<a href="$2" target="_blank" rel="noopener">$2</a>');
}

// Notas de una release → párrafos de introducción y secciones con viñetas.
function parseNotes(md) {
  const notes = { intro: [], sections: [] };
  let section = null;
  for (const raw of (md || '').replace(/\r/g, '').split('\n')) {
    const line = raw.trim();
    if (!line || /^\*\*Full Changelog\*\*/i.test(line)) continue;
    const heading = line.match(/^#{1,4}\s+(.+)$/);
    if (heading) {
      section = { title: heading[1], items: [] };
      notes.sections.push(section);
      continue;
    }
    const item = line.match(/^[-*]\s+(.+)$/);
    if (item) {
      if (!section) {
        section = { title: '', items: [] };
        notes.sections.push(section);
      }
      section.items.push(item[1]);
    } else if (section && section.items.length) {
      section.items[section.items.length - 1] += ' ' + line;
    } else {
      notes.intro.push(line);
    }
  }
  return notes;
}

function firstStable() {
  return releases.findIndex(r => !r.prerelease);
}

function render() {
  const container = document.getElementById('changelog-container');
  container.innerHTML = '';
  releases.forEach((release, idx) => {
    const notes = parseNotes(release.body);
    const item = document.createElement('div');
    item.className = 'changelog-item' + (idx >= VISIBLE_RELEASES ? ' older-release' : '') + (showOlder ? ' show' : '');
    const sections = notes.sections.filter(s => s.items.length).map(s => `
      <div class="changelog-category">
        ${s.title ? `<span class="changelog-category-title">${inline(s.title)}</span>` : ''}
        <ul class="changelog-list">${s.items.map(i => `<li>${inline(i)}</li>`).join('')}</ul>
      </div>`).join('');
    const tag = release.prerelease ? t('changelog_pre') : idx === firstStable() ? t('changelog_latest') : '';
    const date = (release.published_at || '').slice(0, 10);
    item.innerHTML = `
      <div class="changelog-dot"></div>
      <div class="changelog-card">
        <div class="changelog-header">
          <div class="changelog-version">${escapeHtml(release.tag_name)}
            ${tag ? `<span class="latest-tag">${escapeHtml(tag)}</span>` : ''}</div>
          <div class="changelog-date">${escapeHtml(date)}</div>
        </div>
        ${notes.intro.length ? `<p class="changelog-intro">${notes.intro.map(inline).join(' ')}</p>` : ''}
        <div class="changelog-body">${sections}</div>
        <p class="changelog-links">
          <a href="${escapeHtml(release.html_url)}" target="_blank" rel="noopener">${escapeHtml(t('changelog_assets'))}</a>
          <span aria-hidden="true">·</span>
          <a href="https://github.com/FittyAr/FreeKraken/commits/${encodeURIComponent(release.tag_name)}" target="_blank" rel="noopener">${escapeHtml(t('changelog_commits'))}</a>
        </p>
      </div>`;
    container.appendChild(item);
  });
  document.getElementById('changelog-actions').style.display = releases.length > VISIBLE_RELEASES ? 'flex' : 'none';
  updateToggle();
}

function updateToggle() {
  document.getElementById('btn-toggle-text').textContent = t(showOlder ? 'btn_hide_older' : 'btn_show_older');
  document.getElementById('btn-toggle-icon').textContent = showOlder ? '▲' : '▼';
}

function toggleOlderReleases() {
  showOlder = !showOlder;
  document.querySelectorAll('.changelog-item.older-release').forEach(el => el.classList.toggle('show', showOlder));
  updateToggle();
}

async function loadChangelog() {
  try {
    releases = await fetchReleases();
    if (releases.length === 0) throw new Error('No releases');
    render();
  } catch (error) {
    console.error('Error loading releases:', error);
    const status = document.getElementById('changelog-status');
    if (status) {
      status.setAttribute('data-i18n', 'changelog_error');
      status.textContent = t('changelog_error');
    }
  }
}

onLanguageChange.push(() => { if (releases.length) render(); });
document.addEventListener('DOMContentLoaded', loadChangelog);
